#![allow(dead_code)]

use combine_protocol::*;

pub const DISPLAY_JSON: &str = r##"{"foreground":"#ddeeff","background":"#112233","cursor_color":"#aabbcc","cell_width":9,"cell_height":18}"##;

pub const SPACE: &str = "/Users/me/src/trellis";
pub const MCP_CLIENT_MESSAGE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_diagram","arguments":{"source":"classDiagram\n  Animal <|-- Duck\n"}}}"#;
pub const MCP_DAEMON_MESSAGE: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"classes: validated at revision 7"}],"isError":false}}"#;
pub const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
pub const ISSUES_RESULT: &str =
    r#"{"type":"combine/issue@1","records":[],"as_of":"2026-12-01T09:00:00.000Z"}"#;
pub const CLASS_SOURCE: &str = "classDiagram\n  Animal <|-- Duck\n";

pub const SPACE_PLUGINS: &str = r#"{"type":"space_plugins","request":null,"space":"/Users/me/src/trellis","plugins":[{"name":"jira","major":1,"release":"1.4.0","scope":"host","description":"Jira issues","availability":"available","message":null,"types":[{"reference":"jira@1/issue-list","panel_type":"issue-list","title":"Issues","produces":"combine/issue@1","params":[{"name":"limit","type":"integer","title":null,"description":"How many","required":false,"default":50,"enum":null,"const":null,"minimum":1,"maximum":200,"min_length":null,"max_length":null,"pattern":null,"format":null,"setting":null},{"name":"project","type":"string","title":"Project","description":null,"required":true,"default":null,"enum":null,"const":null,"minimum":null,"maximum":null,"min_length":1,"max_length":32,"pattern":"^[A-Z]+$","format":null,"setting":"jira.project"}]}]},{"name":"wiki","major":2,"release":"2.0.1","scope":"project","description":null,"availability":"plugin_unavailable","message":"the plugin wiki isn't installed on this host","types":[]}],"skipped":[{"plugin":"docs@1","reason":"the plugin list is larger than one frame; this plugin isn't listed"}],"settings":{"state":"loaded","values":{"jira.project":"TRL"},"reason":null}}"#;

pub fn space_plugins() -> SpacePlugins {
    SpacePlugins {
        request: None,
        space: s(SPACE),
        plugins: vec![
            PluginEntry {
                name: s("jira"),
                major: 1,
                release: s("1.4.0"),
                scope: PluginScope::Host,
                description: Some(s("Jira issues")),
                availability: PluginAvailability::Available,
                message: None,
                types: vec![PanelTypeListing {
                    reference: s("jira@1/issue-list"),
                    panel_type: s("issue-list"),
                    title: s("Issues"),
                    produces: s("combine/issue@1"),
                    fills: None,
                    params: vec![
                        ParamListing {
                            name: s("limit"),
                            kind: ParamType::Integer,
                            title: None,
                            description: Some(s("How many")),
                            required: false,
                            default: Some(ScalarValue::Number(50.into())),
                            enum_values: None,
                            const_value: None,
                            minimum: Some(1.into()),
                            maximum: Some(200.into()),
                            min_length: None,
                            max_length: None,
                            pattern: None,
                            format: None,
                            setting: None,
                        },
                        ParamListing {
                            name: s("project"),
                            kind: ParamType::String,
                            title: Some(s("Project")),
                            description: None,
                            required: true,
                            default: None,
                            enum_values: None,
                            const_value: None,
                            minimum: None,
                            maximum: None,
                            min_length: Some(1),
                            max_length: Some(32),
                            pattern: Some(s("^[A-Z]+$")),
                            format: None,
                            setting: Some(s("jira.project")),
                        },
                    ],
                }],
            },
            PluginEntry {
                name: s("wiki"),
                major: 2,
                release: s("2.0.1"),
                scope: PluginScope::Project,
                description: None,
                availability: PluginAvailability::PluginUnavailable,
                message: Some(s("the plugin wiki isn't installed on this host")),
                types: vec![],
            },
        ],
        skipped: vec![SkippedPlugin {
            plugin: s("docs@1"),
            reason: s("the plugin list is larger than one frame; this plugin isn't listed"),
        }],
        settings: SettingsListing {
            state: SettingsState::Loaded,
            values: [(s("jira.project"), ScalarValue::String(s("TRL")))].into(),
            reason: None,
        },
    }
}

pub fn s(text: &str) -> String {
    text.to_owned()
}

pub fn json_rpc(text: &str) -> JsonRpcMessage {
    JsonRpcMessage::new(text.to_owned()).unwrap()
}

/// Parses `json`, applies `edit` to its top-level object, and writes it back.
pub fn edited(
    json: &str,
    edit: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
) -> String {
    let mut value: serde_json::Value = serde_json::from_str(json).unwrap();
    edit(value.as_object_mut().unwrap());
    serde_json::to_string(&value).unwrap()
}

/// The JSON text of the golden `key`, without its frame header.
pub fn golden_json(key: &str) -> String {
    let frame = client_goldens()
        .into_iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, _, frame)| frame)
        .or_else(|| {
            daemon_goldens()
                .into_iter()
                .find(|(k, _, _)| *k == key)
                .map(|(_, _, frame)| frame)
        })
        .expect("golden exists");
    String::from_utf8(frame[5..].to_vec()).unwrap()
}

/// Sets the value at the JSON pointer `pointer` in `json`, or removes the key when `value` is
/// `None`. The pointer's last segment is an object key.
pub fn patched(json: &str, pointer: &str, value: Option<serde_json::Value>) -> String {
    let mut root: serde_json::Value = serde_json::from_str(json).unwrap();
    let (parent, key) = pointer.rsplit_once('/').unwrap();
    let target = if parent.is_empty() {
        &mut root
    } else {
        root.pointer_mut(parent).unwrap()
    };
    let object = target.as_object_mut().unwrap();
    match value {
        Some(value) => object.insert(key.to_owned(), value),
        None => object.remove(key),
    };
    serde_json::to_string(&root).unwrap()
}

pub fn decode_client(json: &str) -> Result<ClientMessage, DecodeError> {
    ClientMessage::decode(&control_frame(json)).map(|(m, _)| m)
}

pub fn decode_daemon(json: &str) -> Result<DaemonMessage, DecodeError> {
    DaemonMessage::decode(&control_frame(json)).map(|(m, _)| m)
}

pub fn client_detail(json: &str) -> String {
    match decode_client(json) {
        Err(DecodeError::BadJson { detail }) => detail,
        other => panic!("expected BadJson, got {other:?}: {json}"),
    }
}

pub fn daemon_detail(json: &str) -> String {
    match decode_daemon(json) {
        Err(DecodeError::BadJson { detail }) => detail,
        other => panic!("expected BadJson, got {other:?}: {json}"),
    }
}

pub fn display() -> Display {
    Display {
        foreground: "#ddeeff".into(),
        background: "#112233".into(),
        cursor_color: "#aabbcc".into(),
        cell_width: 9,
        cell_height: 18,
    }
}

pub fn cursor(epoch: u64, seq: u64) -> Cursor {
    Cursor {
        attachment: AttachmentId(7),
        epoch: Epoch(epoch),
        seq: Seq(seq),
    }
}

/// `be32(1 + json.len()) ++ 0x01 ++ json`.
pub fn control_frame(json: &str) -> Vec<u8> {
    frame(1, json.as_bytes())
}

pub fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = ((payload.len() + 1) as u32).to_be_bytes().to_vec();
    out.push(kind);
    out.extend_from_slice(payload);
    out
}

pub fn words(words: &[u64], tail: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
    out.extend_from_slice(tail);
    out
}

pub fn client_goldens() -> Vec<(&'static str, ClientMessage, Vec<u8>)> {
    let attach = format!(
        r#"{{"type":"attach","request":1,"terminal":"fake:t1","options":{{"cols":80,"rows":24,"display":{DISPLAY_JSON},"observe":false,"history":1000}}}}"#
    );
    let set_display =
        format!(r#"{{"type":"set_display","attachment":7,"display":{DISPLAY_JSON}}}"#);
    vec![
        (
            "hello",
            ClientMessage::Hello(Hello {
                protocol_version: PROTOCOL_VERSION,
            }),
            control_frame(&format!(
                r#"{{"type":"hello","protocol_version":{PROTOCOL_VERSION}}}"#
            )),
        ),
        (
            "space_management",
            ClientMessage::SpaceManagement(SpaceManagement {
                request: RequestId(8),
                host_id: HostId(s("host")),
                instance: s("core"),
                op: SpaceManagementOp::Inventory {},
            }),
            control_frame(
                r#"{"type":"space_management","request":8,"host_id":"host","instance":"core","op":{"type":"inventory"}}"#,
            ),
        ),
        (
            "plugin_management",
            ClientMessage::PluginManagement(PluginManagement {
                request: RequestId(9),
                host_id: HostId(s("host")),
                op: PluginOp::List {},
            }),
            control_frame(
                r#"{"type":"plugin_management","request":9,"host_id":"host","op":{"type":"list"}}"#,
            ),
        ),
        (
            "attach",
            ClientMessage::Attach(Attach {
                request: RequestId(1),
                terminal: TermId("fake:t1".into()),
                options: AttachRequestOptions {
                    cols: 80,
                    rows: 24,
                    display: display(),
                    observe: false,
                    history: 1000,
                },
                instance: None,
            }),
            control_frame(&attach),
        ),
        (
            "resume",
            ClientMessage::Resume(Resume {
                request: RequestId(2),
                cursor: cursor(3, 41),
                instance: None,
            }),
            control_frame(
                r#"{"type":"resume","request":2,"cursor":{"attachment":7,"epoch":3,"seq":41}}"#,
            ),
        ),
        (
            "detach",
            ClientMessage::Detach(Detach {
                attachment: AttachmentId(7),
            }),
            control_frame(r#"{"type":"detach","attachment":7}"#),
        ),
        (
            "ack",
            ClientMessage::Ack(Ack {
                cursor: cursor(3, 42),
            }),
            control_frame(r#"{"type":"ack","cursor":{"attachment":7,"epoch":3,"seq":42}}"#),
        ),
        (
            "resize",
            ClientMessage::Resize(Resize {
                attachment: AttachmentId(7),
                cols: 120,
                rows: 40,
                ownership_generation: OwnershipGeneration(5),
            }),
            control_frame(
                r#"{"type":"resize","attachment":7,"cols":120,"rows":40,"ownership_generation":5}"#,
            ),
        ),
        (
            "focus",
            ClientMessage::Focus(Focus {
                attachment: AttachmentId(7),
            }),
            control_frame(r#"{"type":"focus","attachment":7}"#),
        ),
        (
            "set_display",
            ClientMessage::SetDisplay(SetDisplay {
                attachment: AttachmentId(7),
                display: display(),
            }),
            control_frame(&set_display),
        ),
        (
            "request_ownership",
            ClientMessage::RequestOwnership(RequestOwnership {
                attachment: AttachmentId(7),
                if_vacant: None,
            }),
            control_frame(r#"{"type":"request_ownership","attachment":7}"#),
        ),
        (
            "input",
            ClientMessage::Input(Input {
                attachment: AttachmentId(7),
                bytes: b"ls\r".to_vec(),
            }),
            vec![0, 0, 0, 0x0c, 3, 0, 0, 0, 0, 0, 0, 0, 7, 0x6c, 0x73, 0x0d],
        ),
        (
            "automatic_reply",
            ClientMessage::AutomaticReply(AutomaticReply {
                attachment: AttachmentId(7),
                epoch: Epoch(3),
                ownership_generation: OwnershipGeneration(5),
                bytes: b"\x1b[1;1R".to_vec(),
            }),
            frame(4, &words(&[7, 3, 5], b"\x1b[1;1R")),
        ),
        (
            "get_panel",
            ClientMessage::GetPanel(GetPanel {
                request: RequestId(12),
                space: s(SPACE),
                panel: s("classes"),
                from: None,
            }),
            control_frame(
                r#"{"type":"get_panel","request":12,"space":"/Users/me/src/trellis","panel":"classes"}"#,
            ),
        ),
        (
            "get_panel_result",
            ClientMessage::GetPanelResult(GetPanelResult {
                request: RequestId(21),
                space: s(SPACE),
                panel: s("issues"),
                result_id: 7,
            }),
            control_frame(
                r#"{"type":"get_panel_result","request":21,"space":"/Users/me/src/trellis","panel":"issues","result_id":7}"#,
            ),
        ),
        (
            "get_execution_manifest",
            ClientMessage::GetExecutionManifest(GetExecutionManifest {
                request: RequestId(22),
                space: s(SPACE),
                panel: s("issues"),
            }),
            control_frame(
                r#"{"type":"get_execution_manifest","request":22,"space":"/Users/me/src/trellis","panel":"issues"}"#,
            ),
        ),
        (
            "approve_panel",
            ClientMessage::ApprovePanel(ApprovePanel {
                request: RequestId(23),
                space: s(SPACE),
                panel: s("issues"),
                manifest_hash: s(HASH),
            }),
            control_frame(&format!(
                r#"{{"type":"approve_panel","request":23,"space":"/Users/me/src/trellis","panel":"issues","manifest_hash":"{HASH}"}}"#
            )),
        ),
        (
            "create_and_place",
            ClientMessage::CreateAndPlace(CreateAndPlace {
                request: RequestId(24),
                space: s(SPACE),
                plugin: s("jira@1/issue-list"),
                params: CreateParams(
                    [
                        (s("limit"), ScalarValue::Number(50.into())),
                        (s("mine"), ScalarValue::Bool(true)),
                        (s("project"), ScalarValue::String(s("TRL"))),
                    ]
                    .into(),
                ),
                title: None,
                tile: Some(s("a")),
            }),
            control_frame(
                r#"{"type":"create_and_place","request":24,"space":"/Users/me/src/trellis","plugin":"jira@1/issue-list","params":{"limit":50,"mine":true,"project":"TRL"},"title":null,"tile":"a"}"#,
            ),
        ),
        (
            "open_file",
            ClientMessage::OpenFile(OpenFile {
                request: RequestId(26),
                space: s(SPACE),
                path: s("docs/plan.md"),
                tile: None,
            }),
            control_frame(
                r#"{"type":"open_file","request":26,"space":"/Users/me/src/trellis","path":"docs/plan.md","tile":null}"#,
            ),
        ),
        (
            "list_files",
            ClientMessage::ListFiles(ListFiles {
                request: RequestId(27),
                space: s(SPACE),
            }),
            control_frame(r#"{"type":"list_files","request":27,"space":"/Users/me/src/trellis"}"#),
        ),
        (
            "get_file_base",
            ClientMessage::GetFileBase(GetFileBase {
                request: RequestId(28),
                space: s(SPACE),
                panel: s("plan"),
                known: Some(s("1f7a7a472abf3dd9643fd615f6da379c4acb3e3a")),
                from: None,
            }),
            control_frame(
                r#"{"type":"get_file_base","request":28,"space":"/Users/me/src/trellis","panel":"plan","known":"1f7a7a472abf3dd9643fd615f6da379c4acb3e3a"}"#,
            ),
        ),
        (
            "get_file_base_part",
            ClientMessage::GetFileBase(GetFileBase {
                request: RequestId(29),
                space: s(SPACE),
                panel: s("plan"),
                known: None,
                from: Some(BasePart {
                    blob: s("1f7a7a472abf3dd9643fd615f6da379c4acb3e3a"),
                    offset: 1_046_000,
                }),
            }),
            control_frame(
                r#"{"type":"get_file_base","request":29,"space":"/Users/me/src/trellis","panel":"plan","from":{"blob":"1f7a7a472abf3dd9643fd615f6da379c4acb3e3a","offset":1046000}}"#,
            ),
        ),
        (
            "get_snippet",
            ClientMessage::GetSnippet(GetSnippet {
                request: RequestId(30),
                space: s(SPACE),
                panel: s("plan"),
                url: s("https://github.com/o/r/blob/9c1185a5c5e9fc54612808977ee8f548b2258d31/a.rs#L1-L2"),
            }),
            control_frame(
                r#"{"type":"get_snippet","request":30,"space":"/Users/me/src/trellis","panel":"plan","url":"https://github.com/o/r/blob/9c1185a5c5e9fc54612808977ee8f548b2258d31/a.rs#L1-L2"}"#,
            ),
        ),
        (
            "save_setting",
            ClientMessage::SaveSetting(SaveSetting {
                request: RequestId(25),
                space: s(SPACE),
                key: s("jira.project"),
                value: ScalarValue::String(s("TRL")),
                expected: None,
            }),
            control_frame(
                r#"{"type":"save_setting","request":25,"space":"/Users/me/src/trellis","key":"jira.project","value":"TRL","expected":null}"#,
            ),
        ),
        (
            "report_render",
            ClientMessage::ReportRender(ReportRender {
                space: s(SPACE),
                panel: s("classes"),
                revision: 7,
                status: RenderStatus::Rendered,
                error: None,
            }),
            control_frame(
                r#"{"type":"report_render","space":"/Users/me/src/trellis","panel":"classes","revision":7,"status":"rendered","error":null}"#,
            ),
        ),
        (
            "report_render_failed",
            ClientMessage::ReportRender(ReportRender {
                space: s(SPACE),
                panel: s("classes"),
                revision: 8,
                status: RenderStatus::RenderFailed,
                error: Some(PanelError {
                    code: s("render_error"),
                    message: s("the diagram couldn't be drawn"),
                    line: None,
                    column: None,
                    snippet: None,
                }),
            }),
            control_frame(
                r#"{"type":"report_render","space":"/Users/me/src/trellis","panel":"classes","revision":8,"status":"render_failed","error":{"code":"render_error","message":"the diagram couldn't be drawn","line":null,"column":null,"snippet":null}}"#,
            ),
        ),
        (
            "close_panel",
            ClientMessage::ClosePanel(ClosePanel {
                request: RequestId(13),
                space: s(SPACE),
                panel: s("scratch-1"),
                revision: 9,
            }),
            control_frame(
                r#"{"type":"close_panel","request":13,"space":"/Users/me/src/trellis","panel":"scratch-1","revision":9}"#,
            ),
        ),
        (
            "reopen_panel",
            ClientMessage::ReopenPanel(ReopenPanel {
                request: RequestId(16),
                space: s(SPACE),
                panel: s("notes"),
                tile: Some(s("main")),
            }),
            control_frame(
                r#"{"type":"reopen_panel","request":16,"space":"/Users/me/src/trellis","panel":"notes","tile":"main"}"#,
            ),
        ),
        (
            "end_terminal",
            ClientMessage::EndTerminal(EndTerminal {
                request: RequestId(17),
                space: s(SPACE),
                terminal: TermId(s("hc:t8")),
            }),
            control_frame(
                r#"{"type":"end_terminal","request":17,"space":"/Users/me/src/trellis","terminal":"hc:t8"}"#,
            ),
        ),
        (
            "remove_terminal",
            ClientMessage::RemoveTerminal(RemoveTerminal {
                request: RequestId(18),
                space: s(SPACE),
                terminal: TermId(s("hc:t8")),
            }),
            control_frame(
                r#"{"type":"remove_terminal","request":18,"space":"/Users/me/src/trellis","terminal":"hc:t8"}"#,
            ),
        ),
        (
            "rename_terminal",
            ClientMessage::RenameTerminal(RenameTerminal {
                request: RequestId(52),
                space: s(SPACE),
                terminal: TermId(s("hc:t8")),
                name: s("Build"),
            }),
            control_frame(
                r#"{"type":"rename_terminal","request":52,"space":"/Users/me/src/trellis","terminal":"hc:t8","name":"Build"}"#,
            ),
        ),
        (
            "end_subscription",
            ClientMessage::EndSubscription(EndSubscription {
                request: RequestId(51),
                space: s(SPACE),
                terminal: Some(TermId(s("hc:t8"))),
                session: None,
            }),
            control_frame(
                r#"{"type":"end_subscription","request":51,"space":"/Users/me/src/trellis","terminal":"hc:t8","session":null}"#,
            ),
        ),
        (
            "pin_panel",
            ClientMessage::PinPanel(PinPanel {
                request: RequestId(14),
                space: s(SPACE),
                panel: s("classes"),
            }),
            control_frame(
                r#"{"type":"pin_panel","request":14,"space":"/Users/me/src/trellis","panel":"classes"}"#,
            ),
        ),
        (
            "mutate_layout_panel_ops",
            ClientMessage::MutateLayout(MutateLayout {
                request: RequestId(15),
                space: s(SPACE),
                base_layout_revision: 4,
                ops: vec![
                    LayoutOp::AddPanel {
                        panel: s("classes"),
                        tile: Some(s("main")),
                    },
                    LayoutOp::AddPanel {
                        panel: s("notes"),
                        tile: None,
                    },
                    LayoutOp::RemovePanel {
                        panel: s("scratch-1"),
                        tile: s("main"),
                    },
                ],
            }),
            control_frame(
                r#"{"type":"mutate_layout","request":15,"space":"/Users/me/src/trellis","base_layout_revision":4,"ops":[{"op":"add_panel","panel":"classes","tile":"main"},{"op":"add_panel","panel":"notes","tile":null},{"op":"remove_panel","panel":"scratch-1","tile":"main"}]}"#,
            ),
        ),
        (
            "mcp_open",
            ClientMessage::McpOpen(McpOpen {
                request: RequestId(1),
                caller: McpCaller {
                    terminal_id: Some(s("t8")),
                    terminal_socket: Some(s("/tmp/core/demo.sock")),
                    cwd: Some(s("/Users/me/src/trellis/crates")),
                    agent_socket: None,
                    agent_program: None,
                },
            }),
            control_frame(
                r#"{"type":"mcp_open","request":1,"caller":{"terminal_id":"t8","terminal_socket":"/tmp/core/demo.sock","cwd":"/Users/me/src/trellis/crates","agent_socket":null,"agent_program":null}}"#,
            ),
        ),
        (
            "mcp_open_cwd_only",
            ClientMessage::McpOpen(McpOpen {
                request: RequestId(2),
                caller: McpCaller {
                    terminal_id: None,
                    terminal_socket: None,
                    cwd: Some(s(SPACE)),
                    agent_socket: None,
                    agent_program: None,
                },
            }),
            control_frame(
                r#"{"type":"mcp_open","request":2,"caller":{"terminal_id":null,"terminal_socket":null,"cwd":"/Users/me/src/trellis","agent_socket":null,"agent_program":null}}"#,
            ),
        ),
        (
            "mcp_client",
            ClientMessage::Mcp(Mcp {
                message: json_rpc(MCP_CLIENT_MESSAGE),
            }),
            control_frame(&format!(
                r#"{{"type":"mcp","message":{MCP_CLIENT_MESSAGE}}}"#
            )),
        ),
    ]
}

const POINTS: &str = r#"[{"x":"2026-12-30T10:00:00Z","series":"user","y":1.5}]"#;

pub fn daemon_goldens() -> Vec<(&'static str, DaemonMessage, Vec<u8>)> {
    let facts = format!(
        r#"{{"type":"facts","cursor":{{"attachment":7,"epoch":4,"seq":13}},"display":{DISPLAY_JSON}}}"#
    );
    vec![
        (
            "welcome",
            DaemonMessage::Welcome(Welcome {
                protocol_version: PROTOCOL_VERSION,
                host_id: HostId("3f2b8c1e-5d4a-4e6f-9a7b-1c2d3e4f5a6b".into()),
            }),
            control_frame(&format!(
                r#"{{"type":"welcome","protocol_version":{PROTOCOL_VERSION},"host_id":"3f2b8c1e-5d4a-4e6f-9a7b-1c2d3e4f5a6b"}}"#
            )),
        ),
        (
            "space_management_result",
            DaemonMessage::SpaceManagementResult(SpaceManagementResult {
                request: RequestId(8),
                result: SpaceManagementOutcome::Inventory {
                    spaces: vec![ManagedSpace {
                        id: s("sp1"),
                        name: s("Working space"),
                        folder: s("/work"),
                    }],
                },
            }),
            control_frame(
                r#"{"type":"space_management_result","request":8,"result":{"type":"inventory","spaces":[{"id":"sp1","name":"Working space","folder":"/work"}]}}"#,
            ),
        ),
        (
            "plugin_management_result",
            DaemonMessage::PluginManagementResult(PluginManagementResult {
                request: RequestId(9),
                result: PluginOutcome::Listed {
                    installed: vec![InstalledPlugin {
                        target: PluginTarget {
                            name: s("github"),
                            scope: PluginHome::Host {},
                        },
                        release: s("2.2.1"),
                        plugin_hash: s("cc"),
                        project: ProjectState::NotProject,
                        copy: CopyState::Good {},
                        update: None,
                        needs_approval: vec![s("gh")],
                        needs_approval_count: 1,
                        not_set_up: 0,
                        missing_programs: Vec::new(),
                        updated_panels: None,
                    }],
                    starters: vec![StarterRow {
                        name: s("jira"),
                        release: s("2.1.1"),
                    }],
                    starters_missing: false,
                    settings_unusable: false,
                },
            }),
            control_frame(
                r#"{"type":"plugin_management_result","request":9,"result":{"type":"listed","installed":[{"target":{"name":"github","scope":{"type":"host"}},"release":"2.2.1","plugin_hash":"cc","project":"not_project","copy":{"type":"good"},"update":null,"needs_approval":["gh"],"needs_approval_count":1,"not_set_up":0,"missing_programs":[],"updated_panels":null}],"starters":[{"name":"jira","release":"2.1.1"}],"starters_missing":false,"settings_unusable":false}}"#,
            ),
        ),
        (
            "attached",
            DaemonMessage::Attached(Attached {
                request: RequestId(1),
                attachment: AttachmentId(7),
            }),
            control_frame(r#"{"type":"attached","request":1,"attachment":7}"#),
        ),
        (
            "resumed",
            DaemonMessage::Resumed(Resumed {
                request: RequestId(2),
                attachment: AttachmentId(7),
                replay_through: Some(cursor(3, 45)),
            }),
            control_frame(
                r#"{"type":"resumed","request":2,"attachment":7,"replay_through":{"attachment":7,"epoch":3,"seq":45}}"#,
            ),
        ),
        (
            "resumed_none",
            DaemonMessage::Resumed(Resumed {
                request: RequestId(2),
                attachment: AttachmentId(7),
                replay_through: None,
            }),
            control_frame(r#"{"type":"resumed","request":2,"attachment":7,"replay_through":null}"#),
        ),
        (
            "gap",
            DaemonMessage::Gap(Gap {
                attachment: AttachmentId(7),
                request: None,
            }),
            control_frame(r#"{"type":"gap","attachment":7,"request":null}"#),
        ),
        (
            "gap_answering_resume",
            DaemonMessage::Gap(Gap {
                attachment: AttachmentId(7),
                request: Some(RequestId(2)),
            }),
            control_frame(r#"{"type":"gap","attachment":7,"request":2}"#),
        ),
        (
            "ownership",
            DaemonMessage::Ownership(Ownership {
                attachment: AttachmentId(7),
                ownership_generation: OwnershipGeneration(5),
                owner: Some(AttachmentId(9)),
            }),
            control_frame(
                r#"{"type":"ownership","attachment":7,"ownership_generation":5,"owner":9}"#,
            ),
        ),
        (
            "ownership_none",
            DaemonMessage::Ownership(Ownership {
                attachment: AttachmentId(7),
                ownership_generation: OwnershipGeneration(5),
                owner: None,
            }),
            control_frame(
                r#"{"type":"ownership","attachment":7,"ownership_generation":5,"owner":null}"#,
            ),
        ),
        (
            "error",
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::StaleGeneration,
                message: "resize from ownership generation 4; current is 5".into(),
                request: None,
                attachment: Some(AttachmentId(7)),
            }),
            control_frame(
                r#"{"type":"error","code":"stale_generation","message":"resize from ownership generation 4; current is 5","request":null,"attachment":7}"#,
            ),
        ),
        (
            "started",
            DaemonMessage::Started(Started {
                cursor: cursor(4, 10),
                backend_generation: BackendGeneration(2),
                cols: 80,
                rows: 24,
                fidelity: Fidelity::Exact,
                ordered_resizes: true,
            }),
            control_frame(
                r#"{"type":"started","cursor":{"attachment":7,"epoch":4,"seq":10},"backend_generation":2,"cols":80,"rows":24,"fidelity":"exact","ordered_resizes":true}"#,
            ),
        ),
        (
            "data",
            DaemonMessage::Data(Data {
                cursor: cursor(4, 11),
                bytes: b"hi".to_vec(),
            }),
            frame(2, &words(&[7, 4, 11], b"hi")),
        ),
        (
            "resized",
            DaemonMessage::Resized(Resized {
                cursor: cursor(4, 12),
                cols: 120,
                rows: 40,
            }),
            control_frame(
                r#"{"type":"resized","cursor":{"attachment":7,"epoch":4,"seq":12},"cols":120,"rows":40}"#,
            ),
        ),
        (
            "facts",
            DaemonMessage::Facts(Facts {
                cursor: cursor(4, 13),
                display: display(),
            }),
            control_frame(&facts),
        ),
        (
            "resynced",
            DaemonMessage::Resynced(Resynced {
                cursor: cursor(4, 14),
            }),
            control_frame(r#"{"type":"resynced","cursor":{"attachment":7,"epoch":4,"seq":14}}"#),
        ),
        (
            "closed",
            DaemonMessage::Closed(Closed {
                cursor: cursor(4, 15),
                reason: CloseReason::Detached,
            }),
            control_frame(
                r#"{"type":"closed","cursor":{"attachment":7,"epoch":4,"seq":15},"reason":"detached"}"#,
            ),
        ),
        (
            "lost",
            DaemonMessage::Lost(Lost {
                cursor: cursor(4, 16),
            }),
            control_frame(r#"{"type":"lost","cursor":{"attachment":7,"epoch":4,"seq":16}}"#),
        ),
        (
            "panels",
            DaemonMessage::Panels(Panels {
                request: Some(RequestId(5)),
                space: s(SPACE),
                panels: vec![
                    PanelSummary {
                        id: s("classes"),
                        title: Some(s("Class diagram")),
                        renderer: Renderer::Mermaid,
                        revision: 7,
                        state: PanelState::Validated,
                        error: None,
                        created_by: Some(CreatedBy::Agent {
                            slot: Some(s("claude")),
                        }),
                        lifetime: PanelLifetime::Persistent,
                        plugin: None,
                        file: None, page: None, },
                    PanelSummary {
                        id: s("flow"),
                        title: None,
                        renderer: Renderer::Mermaid,
                        revision: 9,
                        state: PanelState::Failed,
                        error: Some(PanelError {
                            code: s("parse_error"),
                            message: s("unexpected token"),
                            line: Some(2),
                            column: Some(11),
                            snippet: Some(s("  A -> B")),
                        }),
                        created_by: Some(CreatedBy::User),
                        lifetime: PanelLifetime::Scratch,
                        plugin: None,
                        file: None, page: None, },
                ],
                closed: vec![ClosedPanel {
                    id: s("notes"),
                    title: Some(s("Notes")),
                    renderer: Renderer::Markdown,
                }],
                skipped: vec![],
                error: None,
            }),
            control_frame(
                r#"{"type":"panels","request":5,"space":"/Users/me/src/trellis","panels":[{"id":"classes","title":"Class diagram","renderer":"mermaid","revision":7,"state":"validated","error":null,"created_by":{"type":"agent","slot":"claude"},"lifetime":"persistent","plugin":null},{"id":"flow","title":null,"renderer":"mermaid","revision":9,"state":"failed","error":{"code":"parse_error","message":"unexpected token","line":2,"column":11,"snippet":"  A -> B"},"created_by":{"type":"user"},"lifetime":"scratch","plugin":null}],"closed":[{"id":"notes","title":"Notes","renderer":"markdown"}],"skipped":[],"error":null}"#,
            ),
        ),
        (
            "terminals",
            DaemonMessage::Terminals(Terminals {
                request: Some(RequestId(7)),
                terminals: vec![TerminalInfo {
                    id: TermId(s("t8")),
                    cwd: s("/Users/me/src/trellis"),
                    argv: vec![s("zsh")],
                    state: TerminalState::Running,
                    exit_code: None,
                    labels: Default::default(),
                    cols: 80,
                    rows: 24,
                    title: None,
                    agent: None,
                    subscribed: None,
                    prompt_refusal: None,
                    name: s("zsh"),
                }],
                spaces: vec![SpaceInfo {
                    id: s("/Users/me/src/trellis"),
                    kind: SpaceKind::Repository,
                    terminals: vec![TermId(s("t8"))],
                    name: s("trellis"),
                    sessions: Vec::new(),
                }],
                backend: BackendInfo {
                    id: s("backend-a"),
                    instance: Some(s("0123abcd")),
                    version: None,
                },
                daemon_version: None,
            }),
            control_frame(
                r#"{"type":"terminals","request":7,"terminals":[{"id":"t8","cwd":"/Users/me/src/trellis","argv":["zsh"],"state":"running","exit_code":null,"labels":{},"cols":80,"rows":24,"title":null,"agent":null,"subscribed":null,"prompt_refusal":null,"name":"zsh"}],"spaces":[{"id":"/Users/me/src/trellis","kind":"repository","terminals":["t8"],"name":"trellis","sessions":[]}],"backend":{"id":"backend-a","instance":"0123abcd"}}"#,
            ),
        ),
        (
            "panels_push",
            DaemonMessage::Panels(Panels {
                request: None,
                space: s(SPACE),
                panels: vec![PanelSummary {
                    id: s("notes"),
                    title: Some(s("Notes")),
                    renderer: Renderer::Markdown,
                    revision: 3,
                    state: PanelState::Validating,
                    error: None,
                    created_by: None,
                    lifetime: PanelLifetime::Scratch,
                    plugin: None,
                    file: None, page: None, }],
                closed: vec![],
                skipped: vec![SkippedPanel {
                    panel: s("build"),
                    reason: s("not a view panel"),
                }],
                error: None,
            }),
            control_frame(
                r#"{"type":"panels","request":null,"space":"/Users/me/src/trellis","panels":[{"id":"notes","title":"Notes","renderer":"markdown","revision":3,"state":"validating","error":null,"created_by":null,"lifetime":"scratch","plugin":null}],"closed":[],"skipped":[{"panel":"build","reason":"not a view panel"}],"error":null}"#,
            ),
        ),
        (
            "panel",
            DaemonMessage::Panel(Panel {
                request: RequestId(12),
                space: s(SPACE),
                id: s("classes"),
                revision: 7,
                renderer: Renderer::Mermaid,
                source: s(CLASS_SOURCE),
                state: PanelState::Validated,
                error: None,
                descriptor: None,
                result: None, next: None }),
            control_frame(
                r#"{"type":"panel","request":12,"space":"/Users/me/src/trellis","id":"classes","revision":7,"renderer":"mermaid","source":"classDiagram\n  Animal <|-- Duck\n","state":"validated","error":null,"descriptor":null,"result":null}"#,
            ),
        ),
        (
            "panel_result",
            DaemonMessage::PanelResult(PanelResult {
                request: RequestId(21),
                space: s(SPACE),
                panel: s("issues"),
                result_id: 7,
                descriptor_hash: s(HASH),
                kind_hash: Some(HASH.into()),
                descriptor: ResultDescriptor {
                    record_type: s("combine/issue@1"),
                    columns: None,
                    x_axis: None,
                    y_axis: None,
                },
                result: ResultJson::new(s(ISSUES_RESULT)).unwrap(),
                appended: 0,
                lines_dropped: 0,
                stream: None,
            }),
            control_frame(&format!(
                r#"{{"type":"panel_result","request":21,"space":"/Users/me/src/trellis","panel":"issues","result_id":7,"descriptor_hash":"{HASH}","kind_hash":"{HASH}","descriptor":{{"record_type":"combine/issue@1","columns":null,"x_axis":null}},"result":{ISSUES_RESULT},"appended":0,"lines_dropped":0}}"#
            )),
        ),
        (
            "panel_result_stream",
            DaemonMessage::PanelResult(PanelResult {
                request: RequestId(22),
                space: s(SPACE),
                panel: s("cpu"),
                result_id: 8,
                descriptor_hash: s(HASH),
                kind_hash: None,
                descriptor: ResultDescriptor {
                    record_type: s("combine/series@1"),
                    columns: None,
                    x_axis: Some(XAxis::Time),
                    y_axis: YAxis::new(0.0, 100.0).map(Box::new),
                },
                result: ResultJson::new(s(POINTS)).unwrap(),
                appended: 42,
                lines_dropped: 2,
                stream: Some(Box::new(ResultStream {
                    live: true,
                    points_skipped: 12,
                    updated_ms: Some(1_798_621_200_123),
                })),
            }),
            control_frame(&format!(
                r#"{{"type":"panel_result","request":22,"space":"/Users/me/src/trellis","panel":"cpu","result_id":8,"descriptor_hash":"{HASH}","kind_hash":null,"descriptor":{{"record_type":"combine/series@1","columns":null,"x_axis":"time","y_axis":{{"min":0,"max":100}}}},"result":{POINTS},"appended":42,"lines_dropped":2,"stream":{{"live":true,"points_skipped":12,"updated_ms":1798621200123}}}}"#
            )),
        ),
        (
            "panel_result_append",
            DaemonMessage::PanelResultAppend(PanelResultAppend {
                space: s(SPACE),
                panel: s("log"),
                result_id: 7,
                from_seq: 12,
                records: RecordsJson::new(s(r#"[{"text":"one"},{"text":"two"}]"#)).unwrap(),
                lines_dropped: 3,
                kept: None,
                updated_ms: None,
            }),
            control_frame(
                r#"{"type":"panel_result_append","space":"/Users/me/src/trellis","panel":"log","result_id":7,"from_seq":12,"records":[{"text":"one"},{"text":"two"}],"lines_dropped":3}"#,
            ),
        ),
        (
            "panel_result_append_empty",
            DaemonMessage::PanelResultAppend(PanelResultAppend {
                space: s(SPACE),
                panel: s("log"),
                result_id: 7,
                from_seq: 14,
                records: RecordsJson::new(s("[]")).unwrap(),
                lines_dropped: 4,
                kept: None,
                updated_ms: None,
            }),
            control_frame(
                r#"{"type":"panel_result_append","space":"/Users/me/src/trellis","panel":"log","result_id":7,"from_seq":14,"records":[],"lines_dropped":4}"#,
            ),
        ),
        (
            "panel_result_append_points",
            DaemonMessage::PanelResultAppend(PanelResultAppend {
                space: s(SPACE),
                panel: s("cpu"),
                result_id: 8,
                from_seq: 40,
                records: RecordsJson::new(s(POINTS)).unwrap(),
                lines_dropped: 0,
                kept: Some(600),
                updated_ms: Some(1_798_621_200_123),
            }),
            control_frame(&format!(
                r#"{{"type":"panel_result_append","space":"/Users/me/src/trellis","panel":"cpu","result_id":8,"from_seq":40,"records":{POINTS},"lines_dropped":0,"kept":600,"updated_ms":1798621200123}}"#
            )),
        ),
        (
            "panel_result_replace",
            DaemonMessage::PanelResultReplace(PanelResultReplace {
                space: s(SPACE),
                panel: s("procs"),
                result_id: 9,
                seq: 3,
                records: RecordsJson::new(s(r#"[{"key":"a","cells":{"cpu":1.5}}]"#)).unwrap(),
                updated_ms: 1_798_621_200_123,
            }),
            control_frame(
                r#"{"type":"panel_result_replace","space":"/Users/me/src/trellis","panel":"procs","result_id":9,"seq":3,"records":[{"key":"a","cells":{"cpu":1.5}}],"updated_ms":1798621200123}"#,
            ),
        ),
        (
            "panel_stream_state",
            DaemonMessage::PanelStreamState(PanelStreamState {
                space: s(SPACE),
                panel: s("cpu"),
                result_id: 8,
                live: true,
                lines_dropped: 2,
                points_skipped: 12,
            }),
            control_frame(
                r#"{"type":"panel_stream_state","space":"/Users/me/src/trellis","panel":"cpu","result_id":8,"live":true,"lines_dropped":2,"points_skipped":12}"#,
            ),
        ),
        (
            "execution_manifest",
            DaemonMessage::ExecutionManifest(ExecutionManifest {
                request: RequestId(22),
                space: s(SPACE),
                panel: s("issues"),
                manifest_hash: s(HASH),
                approved: false,
                manifest: s(r#"{"version":1}"#),
                params: vec![
                    ManifestParam {
                        name: s("project"),
                        value: serde_json::json!("TRL"),
                        from: ParamSource::Setting,
                        setting: Some(s("jira.project")),
                    },
                    ManifestParam {
                        name: s("limit"),
                        value: serde_json::json!(50),
                        from: ParamSource::Default,
                        setting: None,
                    },
                ],
                unapproved_settings: vec![s("jira.project")],
                also: vec![s("mine")],
                every_space: false,
            }),
            control_frame(&format!(
                r#"{{"type":"execution_manifest","request":22,"space":"/Users/me/src/trellis","panel":"issues","manifest_hash":"{HASH}","approved":false,"manifest":"{{\"version\":1}}","params":[{{"name":"project","value":"TRL","from":"setting","setting":"jira.project"}},{{"name":"limit","value":50,"from":"default","setting":null}}],"unapproved_settings":["jira.project"],"also":["mine"],"every_space":false}}"#
            )),
        ),
        (
            "panel_approved",
            DaemonMessage::PanelApproved(PanelApproved {
                request: RequestId(23),
                space: s(SPACE),
                panel: s("issues"),
                manifest_hash: s(HASH),
            }),
            control_frame(&format!(
                r#"{{"type":"panel_approved","request":23,"space":"/Users/me/src/trellis","panel":"issues","manifest_hash":"{HASH}"}}"#
            )),
        ),
        (
            "result_gone_error",
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::ResultGone,
                message: s("the result 7 is no longer the panel's current result"),
                request: Some(RequestId(21)),
                attachment: None,
            }),
            control_frame(
                r#"{"type":"error","code":"result_gone","message":"the result 7 is no longer the panel's current result","request":21,"attachment":null}"#,
            ),
        ),
        (
            "manifest_changed_error",
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::ManifestChanged,
                message: s("the execution manifest of panel issues changed since it was shown; review it again"),
                request: Some(RequestId(23)),
                attachment: None,
            }),
            control_frame(
                r#"{"type":"error","code":"manifest_changed","message":"the execution manifest of panel issues changed since it was shown; review it again","request":23,"attachment":null}"#,
            ),
        ),
        (
            "panel_created",
            DaemonMessage::PanelCreated(PanelCreated {
                request: RequestId(24),
                space: s(SPACE),
                panel: s("panel-7"),
            }),
            control_frame(
                r#"{"type":"panel_created","request":24,"space":"/Users/me/src/trellis","panel":"panel-7"}"#,
            ),
        ),
        (
            "files",
            DaemonMessage::Files(Files {
                request: RequestId(27),
                space: s(SPACE),
                files: vec![s("README.md"), s("docs/plan.md")],
                truncated: true,
            }),
            control_frame(
                r#"{"type":"files","request":27,"space":"/Users/me/src/trellis","files":["README.md","docs/plan.md"],"truncated":true}"#,
            ),
        ),
        (
            "file_base",
            DaemonMessage::FileBase(FileBase {
                request: RequestId(28),
                path: s("docs/plan.md"),
                base: Some(s("origin/main")),
                commit: Some(s("9c1185a5c5e9fc54612808977ee8f548b2258d31")),
                result: FileBaseResult::Text {
                    blob: s("1f7a7a472abf3dd9643fd615f6da379c4acb3e3a"),
                    part: s("# Plan\n"),
                    next: Some(7),
                },
            }),
            control_frame(
                r##"{"type":"file_base","request":28,"path":"docs/plan.md","base":"origin/main","commit":"9c1185a5c5e9fc54612808977ee8f548b2258d31","result":{"type":"text","blob":"1f7a7a472abf3dd9643fd615f6da379c4acb3e3a","part":"# Plan\n","next":7}}"##,
            ),
        ),
        (
            "file_base_problem",
            DaemonMessage::FileBase(FileBase {
                request: RequestId(29),
                path: s("docs/plan.md"),
                base: None,
                commit: None,
                result: FileBaseResult::Problem {
                    code: s("changes_failed"),
                    message: s("This folder isn't in a git repository."),
                },
            }),
            control_frame(
                r#"{"type":"file_base","request":29,"path":"docs/plan.md","base":null,"commit":null,"result":{"type":"problem","code":"changes_failed","message":"This folder isn't in a git repository."}}"#,
            ),
        ),
        (
            "snippet",
            DaemonMessage::Snippet(Snippet {
                request: RequestId(30),
                result: SnippetResult::Lines {
                    first: 1,
                    last: 2,
                    from: SnippetFrom::Project,
                    lines: vec![s("fn main() {"), s("}")],
                },
            }),
            control_frame(
                r#"{"type":"snippet","request":30,"result":{"type":"lines","first":1,"last":2,"from":"project","lines":["fn main() {","}"]}}"#,
            ),
        ),
        (
            "snippet_problem",
            DaemonMessage::Snippet(Snippet {
                request: RequestId(31),
                result: SnippetResult::Problem {
                    code: s("not_in_project"),
                    message: s("This commit isn't in this project."),
                    target: None,
                },
            }),
            control_frame(
                r#"{"type":"snippet","request":31,"result":{"type":"problem","code":"not_in_project","message":"This commit isn't in this project."}}"#,
            ),
        ),
        (
            "snippet_review",
            DaemonMessage::Snippet(Snippet {
                request: RequestId(32),
                result: SnippetResult::Problem {
                    code: s("not_approved"),
                    message: s("To show these lines, approve GitHub's file source."),
                    target: Some(PluginTarget {
                        name: s("github"),
                        scope: PluginHome::Host {},
                    }),
                },
            }),
            control_frame(
                r#"{"type":"snippet","request":32,"result":{"type":"problem","code":"not_approved","message":"To show these lines, approve GitHub's file source.","target":{"name":"github","scope":{"type":"host"}}}}"#,
            ),
        ),
        (
            "setting_saved",
            DaemonMessage::SettingSaved(SettingSaved {
                request: RequestId(25),
                space: s(SPACE),
                key: s("jira.project"),
                approved: true,
            }),
            control_frame(
                r#"{"type":"setting_saved","request":25,"space":"/Users/me/src/trellis","key":"jira.project","approved":true}"#,
            ),
        ),
        (
            "space_plugins",
            DaemonMessage::SpacePlugins(space_plugins()),
            control_frame(SPACE_PLUGINS),
        ),
        (
            "setting_conflict_error",
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::SettingConflict,
                message: s("the setting jira.project changed since it was shown, so it wasn't saved"),
                request: Some(RequestId(25)),
                attachment: None,
            }),
            control_frame(
                r#"{"type":"error","code":"setting_conflict","message":"the setting jira.project changed since it was shown, so it wasn't saved","request":25,"attachment":null}"#,
            ),
        ),
        (
            "read_only_error",
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::ReadOnly,
                message: s("Combine can't write the project's files, so jira.project wasn't saved: the folder is read only"),
                request: Some(RequestId(25)),
                attachment: None,
            }),
            control_frame(
                r#"{"type":"error","code":"read_only","message":"Combine can't write the project's files, so jira.project wasn't saved: the folder is read only","request":25,"attachment":null}"#,
            ),
        ),
        (
            "panel_closed",
            DaemonMessage::PanelClosed(PanelClosed {
                request: RequestId(13),
                space: s(SPACE),
                panel: s("scratch-1"),
            }),
            control_frame(
                r#"{"type":"panel_closed","request":13,"space":"/Users/me/src/trellis","panel":"scratch-1"}"#,
            ),
        ),
        (
            "changes_reviews",
            DaemonMessage::ChangesReviews(Box::new(ChangesReviews {
                space: s(SPACE),
                branch: None,
                view: None,
                error: None,
                worktrees: Vec::new(),
            })),
            control_frame(
                r#"{"type":"changes_reviews","space":"/Users/me/src/trellis","branch":null,"view":null,"error":null}"#,
            ),
        ),
        (
            "changes_reviews_of_a_worktree",
            DaemonMessage::ChangesReviews(Box::new(ChangesReviews {
                space: s(SPACE),
                branch: None,
                view: None,
                error: None,
                worktrees: vec![WorktreeReviews {
                    worktree: s("/Users/me/src/fix"),
                    branch: None,
                    view: None,
                    error: Some(PanelError {
                        code: s("plugin_unavailable"),
                        message: s("This worktree is gone."),
                        line: None,
                        column: None,
                        snippet: None,
                    }),
                }],
            })),
            control_frame(
                r#"{"type":"changes_reviews","space":"/Users/me/src/trellis","branch":null,"view":null,"error":null,"worktrees":[{"worktree":"/Users/me/src/fix","branch":null,"view":null,"error":{"code":"plugin_unavailable","message":"This worktree is gone.","line":null,"column":null,"snippet":null}}]}"#,
            ),
        ),
        (
            "panel_pinned",
            DaemonMessage::PanelPinned(PanelPinned {
                request: RequestId(14),
                space: s(SPACE),
                panel: s("classes"),
            }),
            control_frame(
                r#"{"type":"panel_pinned","request":14,"space":"/Users/me/src/trellis","panel":"classes"}"#,
            ),
        ),
        (
            "panel_reopened",
            DaemonMessage::PanelReopened(PanelReopened {
                request: RequestId(16),
                space: s(SPACE),
                panel: s("notes"),
            }),
            control_frame(
                r#"{"type":"panel_reopened","request":16,"space":"/Users/me/src/trellis","panel":"notes"}"#,
            ),
        ),
        (
            "terminal_ended",
            DaemonMessage::TerminalEnded(TerminalEnded {
                request: RequestId(17),
                space: s(SPACE),
                terminal: TermId(s("hc:t8")),
            }),
            control_frame(
                r#"{"type":"terminal_ended","request":17,"space":"/Users/me/src/trellis","terminal":"hc:t8"}"#,
            ),
        ),
        (
            "terminal_removed",
            DaemonMessage::TerminalRemoved(TerminalRemoved {
                request: RequestId(18),
                space: s(SPACE),
                terminal: TermId(s("hc:t8")),
            }),
            control_frame(
                r#"{"type":"terminal_removed","request":18,"space":"/Users/me/src/trellis","terminal":"hc:t8"}"#,
            ),
        ),
        (
            "terminal_renamed",
            DaemonMessage::TerminalRenamed(TerminalRenamed {
                request: RequestId(52),
                space: s(SPACE),
                terminal: TermId(s("hc:t8")),
            }),
            control_frame(
                r#"{"type":"terminal_renamed","request":52,"space":"/Users/me/src/trellis","terminal":"hc:t8"}"#,
            ),
        ),
        (
            "subscription_ended",
            DaemonMessage::SubscriptionEnded(SubscriptionEnded {
                request: RequestId(51),
                space: s(SPACE),
                terminal: Some(TermId(s("hc:t8"))),
                session: None,
                ended: true,
            }),
            control_frame(
                r#"{"type":"subscription_ended","request":51,"space":"/Users/me/src/trellis","terminal":"hc:t8","session":null,"ended":true}"#,
            ),
        ),
        (
            "subscription_ended_none",
            DaemonMessage::SubscriptionEnded(SubscriptionEnded {
                request: RequestId(52),
                space: s(SPACE),
                terminal: Some(TermId(s("hc:t9"))),
                session: None,
                ended: false,
            }),
            control_frame(
                r#"{"type":"subscription_ended","request":52,"space":"/Users/me/src/trellis","terminal":"hc:t9","session":null,"ended":false}"#,
            ),
        ),
        (
            "terminals_subscribed",
            DaemonMessage::Terminals(Terminals {
                request: None,
                terminals: vec![
                    TerminalInfo {
                        id: TermId(s("t8")),
                        cwd: s(SPACE),
                        argv: vec![s("zsh")],
                        state: TerminalState::Running,
                        exit_code: None,
                        labels: Default::default(),
                        cols: 80,
                        rows: 24,
                        title: None,
                        agent: None,
                        subscribed: None,
                        prompt_refusal: None,
                        name: s("zsh"),
                    },
                    TerminalInfo {
                        id: TermId(s("t9")),
                        cwd: s(SPACE),
                        argv: vec![s("claude")],
                        state: TerminalState::Running,
                        exit_code: None,
                        labels: Default::default(),
                        cols: 80,
                        rows: 24,
                        title: None,
                        agent: None,
                        subscribed: Some(SubscriptionDelivery::Prompt),
                        prompt_refusal: None,
                        name: s("claude"),
                    },
                    TerminalInfo {
                        id: TermId(s("t10")),
                        cwd: s(SPACE),
                        argv: vec![s("claude")],
                        state: TerminalState::Running,
                        exit_code: None,
                        labels: Default::default(),
                        cols: 80,
                        rows: 24,
                        title: None,
                        agent: None,
                        subscribed: Some(SubscriptionDelivery::Stream),
                        prompt_refusal: None,
                        name: s("claude"),
                    },
                ],
                spaces: vec![SpaceInfo {
                    id: s("/Users/me/src/trellis"),
                    kind: SpaceKind::Repository,
                    terminals: vec![TermId(s("t8")), TermId(s("t9")), TermId(s("t10"))],
                    name: s("trellis"),
                    sessions: Vec::new(),
                }],
                backend: BackendInfo {
                    id: s("backend-a"),
                    instance: Some(s("0123abcd")),
                    version: None,
                },
                daemon_version: None,
            }),
            control_frame(
                r#"{"type":"terminals","request":null,"terminals":[{"id":"t8","cwd":"/Users/me/src/trellis","argv":["zsh"],"state":"running","exit_code":null,"labels":{},"cols":80,"rows":24,"title":null,"agent":null,"subscribed":null,"prompt_refusal":null,"name":"zsh"},{"id":"t9","cwd":"/Users/me/src/trellis","argv":["claude"],"state":"running","exit_code":null,"labels":{},"cols":80,"rows":24,"title":null,"agent":null,"subscribed":"prompt","prompt_refusal":null,"name":"claude"},{"id":"t10","cwd":"/Users/me/src/trellis","argv":["claude"],"state":"running","exit_code":null,"labels":{},"cols":80,"rows":24,"title":null,"agent":null,"subscribed":"stream","prompt_refusal":null,"name":"claude"}],"spaces":[{"id":"/Users/me/src/trellis","kind":"repository","terminals":["t8","t9","t10"],"name":"trellis","sessions":[]}],"backend":{"id":"backend-a","instance":"0123abcd"}}"#,
            ),
        ),
        (
            "error_still_running",
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::StillRunning,
                message: s("the terminal is still running; end it first"),
                request: Some(RequestId(18)),
                attachment: None,
            }),
            control_frame(
                r#"{"type":"error","code":"still_running","message":"the terminal is still running; end it first","request":18,"attachment":null}"#,
            ),
        ),
        (
            "error_remote_terminal",
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::RemoteTerminal,
                message: s("the terminal is another machine's"),
                request: Some(RequestId(17)),
                attachment: None,
            }),
            control_frame(
                r#"{"type":"error","code":"remote_terminal","message":"the terminal is another machine's","request":17,"attachment":null}"#,
            ),
        ),
        (
            "mcp_opened",
            DaemonMessage::McpOpened(McpOpened {
                request: RequestId(1),
                space: s(SPACE),
            }),
            control_frame(r#"{"type":"mcp_opened","request":1,"space":"/Users/me/src/trellis"}"#),
        ),
        (
            "mcp_daemon",
            DaemonMessage::Mcp(Mcp {
                message: json_rpc(MCP_DAEMON_MESSAGE),
            }),
            control_frame(&format!(
                r#"{{"type":"mcp","message":{MCP_DAEMON_MESSAGE}}}"#
            )),
        ),
        (
            "error_unknown_panel",
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::UnknownPanel,
                message: s("the space has no panel classes"),
                request: Some(RequestId(12)),
                attachment: None,
            }),
            control_frame(
                r#"{"type":"error","code":"unknown_panel","message":"the space has no panel classes","request":12,"attachment":null}"#,
            ),
        ),
        (
            "stale_panel_error",
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::StalePanel,
                message: s("the panel scratch-1 has changed since revision 9, so it wasn't closed"),
                request: Some(RequestId(13)),
                attachment: None,
            }),
            control_frame(
                r#"{"type":"error","code":"stale_panel","message":"the panel scratch-1 has changed since revision 9, so it wasn't closed","request":13,"attachment":null}"#,
            ),
        ),
        (
            "error_unknown_caller",
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::UnknownCaller,
                message: s("no terminal or space matches the caller"),
                request: Some(RequestId(1)),
                attachment: None,
            }),
            control_frame(
                r#"{"type":"error","code":"unknown_caller","message":"no terminal or space matches the caller","request":1,"attachment":null}"#,
            ),
        ),
        (
            "error_panel_limit",
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::PanelLimit,
                message: s("the space already has 100 panels; the limit is 100"),
                request: None,
                attachment: None,
            }),
            control_frame(
                r#"{"type":"error","code":"panel_limit","message":"the space already has 100 panels; the limit is 100","request":null,"attachment":null}"#,
            ),
        ),
    ]
}

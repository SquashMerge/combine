//! Protocol version 12: the panel picker. `create_and_place` and `save_setting`, their replies, the
//! `space_plugins` listing, the `setting_conflict` and `read_only` codes, and the bounds on the
//! scalars they carry.

mod common;

use combine_protocol::*;
use common::*;
use serde_json::json;

fn golden(key: &str) -> (ClientMessage, Vec<u8>) {
    let (_, message, frame) = client_goldens()
        .into_iter()
        .find(|(k, _, _)| *k == key)
        .unwrap();
    (message, frame)
}

fn daemon_golden(key: &str) -> (DaemonMessage, Vec<u8>) {
    let (_, message, frame) = daemon_goldens()
        .into_iter()
        .find(|(k, _, _)| *k == key)
        .unwrap();
    (message, frame)
}

fn error_for(code: &str, request: u64) -> String {
    format!(
        r#"{{"type":"error","code":"{code}","message":"no","request":{request},"attachment":null}}"#
    )
}

#[test]
fn the_five_messages_round_trip() {
    for key in ["create_and_place", "save_setting"] {
        let (message, frame) = golden(key);
        assert_eq!(message.type_name(), key);
        assert_eq!(message.encode().unwrap(), frame);
        assert_eq!(ClientMessage::decode(&frame).unwrap().0, message);
    }
    for key in ["panel_created", "setting_saved", "space_plugins"] {
        let (message, frame) = daemon_golden(key);
        assert_eq!(message.type_name(), key);
        assert_eq!(message.encode().unwrap(), frame);
        assert_eq!(DaemonMessage::decode(&frame).unwrap().0, message);
        assert_eq!(message.stream_attachment(), None);
        assert_eq!(message.cursor(), None);
    }
}

#[test]
fn the_v12_codes_have_their_wire_names() {
    for (key, code, name) in [
        (
            "setting_conflict_error",
            ErrorCode::SettingConflict,
            "setting_conflict",
        ),
        ("read_only_error", ErrorCode::ReadOnly, "read_only"),
    ] {
        let (message, frame) = daemon_golden(key);
        match &message {
            DaemonMessage::Error(error) => assert_eq!(error.code, code),
            other => panic!("expected an error, got {other:?}"),
        }
        assert_eq!(message.encode().unwrap(), frame);
        assert_eq!(DaemonMessage::decode(&frame).unwrap().0, message);
        assert_eq!(serde_json::to_string(&code).unwrap(), format!("\"{name}\""));
    }
}

#[test]
fn create_and_place_answers_are_the_closed_set() {
    for code in [
        ErrorCode::InvalidRequest,
        ErrorCode::UnknownSpace,
        ErrorCode::PanelLimit,
    ] {
        let name = serde_json::to_value(code).unwrap();
        let json = error_for(name.as_str().unwrap(), 24);
        match decode_daemon(&json).unwrap() {
            DaemonMessage::Error(error) => {
                assert_eq!(error.code, code);
                assert_eq!(error.request, Some(RequestId(24)));
            }
            other => panic!("expected an error, got {other:?}"),
        }
    }
}

#[test]
fn save_setting_answers_are_the_closed_set() {
    for code in [
        ErrorCode::InvalidRequest,
        ErrorCode::UnknownSpace,
        ErrorCode::SettingConflict,
        ErrorCode::ReadOnly,
        ErrorCode::Internal,
    ] {
        let name = serde_json::to_value(code).unwrap();
        let message = DaemonMessage::Error(ErrorMessage {
            code,
            message: s("no"),
            request: Some(RequestId(25)),
            attachment: None,
        });
        let frame = message.encode().unwrap();
        assert_eq!(
            frame[5..],
            *error_for(name.as_str().unwrap(), 25).as_bytes()
        );
        assert_eq!(DaemonMessage::decode(&frame).unwrap().0, message);
    }
}

#[test]
fn the_client_has_three_new_requests() {
    let v11_requests = [
        "hello",
        "attach",
        "resume",
        "detach",
        "ack",
        "resize",
        "focus",
        "set_display",
        "request_ownership",
        "watch_terminals",
        "watch_layout",
        "unwatch_layout",
        "mutate_layout",
        "list_templates",
        "spawn_terminal",
        "get_panel",
        "get_panel_result",
        "get_execution_manifest",
        "approve_panel",
        "report_render",
        "close_panel",
        "pin_panel",
        "reopen_panel",
        "end_terminal",
        "remove_terminal",
        "mcp_open",
        "mcp",
    ];
    let decoded: Vec<&str> = client_goldens()
        .iter()
        .map(|(_, message, _)| message.type_name())
        .filter(|name| {
            !v11_requests.contains(name)
                && ![
                    "input",
                    "automatic_reply",
                    "space_management",
                    "plugin_management",
                    "open_file",
                    "list_files",
                    "get_file_base",
                    "get_snippet",
                    "rename_terminal",
                ]
                .contains(name)
        })
        .collect();
    assert_eq!(
        decoded,
        ["create_and_place", "save_setting", "end_subscription"]
    );
}

#[test]
fn create_and_place_needs_every_field() {
    let base = golden_json("create_and_place");
    for field in ["request", "space", "plugin", "params", "title", "tile"] {
        client_detail(&patched(&base, &format!("/{field}"), None));
    }
    let titled = patched(&base, "/title", Some(json!("Mine")));
    match decode_client(&titled).unwrap() {
        ClientMessage::CreateAndPlace(create) => assert_eq!(create.title, Some(s("Mine"))),
        other => panic!("expected create_and_place, got {other:?}"),
    }
}

#[test]
fn save_setting_needs_every_field() {
    let base = golden_json("save_setting");
    for field in ["request", "space", "key", "value", "expected"] {
        client_detail(&patched(&base, &format!("/{field}"), None));
    }
    for bad in [json!(null), json!([1]), json!({"a": 1})] {
        client_detail(&patched(&base, "/value", Some(bad)));
    }
    for bad in [json!([1]), json!({"a": 1})] {
        client_detail(&patched(&base, "/expected", Some(bad)));
    }
    for good in [json!(true), json!(1.5), json!("x"), json!(-3)] {
        let json = patched(&base, "/expected", Some(good.clone()));
        match decode_client(&json).unwrap() {
            ClientMessage::SaveSetting(save) => {
                assert_eq!(serde_json::Value::from(save.expected.unwrap()), good)
            }
            other => panic!("expected save_setting, got {other:?}"),
        }
    }
}

#[test]
fn create_and_place_params_are_scalars_only() {
    let base = golden_json("create_and_place");
    for bad in [json!(null), json!([1]), json!({"a": 1})] {
        client_detail(&patched(&base, "/params/limit", Some(bad)));
    }
    client_detail(&patched(&base, "/params", Some(json!([]))));
    client_detail(&patched(&base, "/params", Some(json!("x"))));
    client_detail(&patched(&base, "/params", None));
}

#[test]
fn create_and_place_takes_32_params_and_refuses_a_33rd() {
    let base = golden_json("create_and_place");
    let params = |n: usize| {
        let entries: serde_json::Map<String, serde_json::Value> =
            (0..n).map(|i| (format!("p{i:02}"), json!(i))).collect();
        patched(&base, "/params", Some(serde_json::Value::Object(entries)))
    };
    match decode_client(&params(CREATE_PARAMS_MAX)).unwrap() {
        ClientMessage::CreateAndPlace(create) => assert_eq!(create.params.0.len(), 32),
        other => panic!("expected create_and_place, got {other:?}"),
    }
    let detail = client_detail(&params(CREATE_PARAMS_MAX + 1));
    assert!(
        detail.contains("params holds more than 32 values"),
        "{detail}"
    );
}

#[test]
fn create_and_place_refuses_a_repeated_param_name() {
    let json = golden_json("create_and_place").replace(
        r#""params":{"limit":50,"mine":true,"project":"TRL"}"#,
        r#""params":{"limit":50,"limit":51}"#,
    );
    let detail = client_detail(&json);
    assert!(detail.contains("params repeats a name"), "{detail}");
}

#[test]
fn scalars_keep_their_json_form() {
    let json = golden_json("create_and_place").replace(
        r#""limit":50,"mine":true,"project":"TRL""#,
        r#""a":1.5,"b":-7,"c":18446744073709551615,"d":"é\n","e":false"#,
    );
    match decode_client(&json).unwrap() {
        ClientMessage::CreateAndPlace(create) => {
            let text = serde_json::to_string(&create.params).unwrap();
            assert_eq!(
                text,
                r#"{"a":1.5,"b":-7,"c":18446744073709551615,"d":"é\n","e":false}"#
            );
        }
        other => panic!("expected create_and_place, got {other:?}"),
    }
    assert_eq!(
        ScalarValue::try_from(json!("x")),
        Ok(ScalarValue::String(s("x")))
    );
    assert_eq!(ScalarValue::try_from(json!(null)), Err(json!(null)));
    assert_eq!(ScalarValue::try_from(json!([1])), Err(json!([1])));
}

#[test]
fn space_plugins_needs_every_field() {
    let base = golden_json("space_plugins");
    for field in ["request", "space", "plugins", "skipped", "settings"] {
        daemon_detail(&patched(&base, &format!("/{field}"), None));
    }
    for field in [
        "name",
        "major",
        "release",
        "scope",
        "description",
        "availability",
        "message",
        "types",
    ] {
        daemon_detail(&patched(&base, &format!("/plugins/0/{field}"), None));
    }
    for field in ["reference", "panel_type", "title", "produces", "params"] {
        daemon_detail(&patched(
            &base,
            &format!("/plugins/0/types/0/{field}"),
            None,
        ));
    }
    for field in [
        "name",
        "type",
        "title",
        "description",
        "required",
        "default",
        "enum",
        "const",
        "minimum",
        "maximum",
        "min_length",
        "max_length",
        "pattern",
        "format",
        "setting",
    ] {
        daemon_detail(&patched(
            &base,
            &format!("/plugins/0/types/0/params/1/{field}"),
            None,
        ));
    }
    for field in ["plugin", "reason"] {
        daemon_detail(&patched(&base, &format!("/skipped/0/{field}"), None));
    }
    for field in ["state", "values", "reason"] {
        daemon_detail(&patched(&base, &format!("/settings/{field}"), None));
    }
}

#[test]
fn space_plugins_refuses_unknown_enum_values() {
    let base = golden_json("space_plugins");
    for (pointer, bad) in [
        ("/plugins/0/availability", "sleeping"),
        ("/plugins/0/scope", "user"),
        ("/settings/state", "stale"),
        ("/plugins/0/types/0/params/0/type", "array"),
    ] {
        daemon_detail(&patched(&base, pointer, Some(json!(bad))));
    }
    daemon_detail(&patched(
        &base,
        "/plugins/0/types/0/params/1/format",
        Some(json!("email")),
    ));
    for (pointer, good) in [
        ("/plugins/0/availability", "lockfile_mismatch"),
        ("/plugins/0/availability", "lockfile_unusable"),
        ("/settings/state", "loading"),
        ("/settings/state", "missing"),
        ("/settings/state", "unusable"),
        ("/plugins/0/types/0/params/0/type", "number"),
        ("/plugins/0/types/0/params/0/type", "boolean"),
        ("/plugins/0/types/0/params/1/format", "date_time"),
        ("/plugins/0/types/0/params/1/format", "uri"),
    ] {
        decode_daemon(&patched(&base, pointer, Some(json!(good)))).unwrap();
    }
}

#[test]
fn space_plugins_values_are_scalars_only() {
    let base = golden_json("space_plugins");
    for bad in [json!(null), json!([1]), json!({"a": 1})] {
        daemon_detail(&patched(&base, "/settings/values/jira.project", Some(bad)));
    }
    daemon_detail(&patched(
        &base,
        "/plugins/0/types/0/params/0/enum",
        Some(json!([1, [2]])),
    ));
}

#[test]
fn space_plugins_carries_its_request_when_it_answers_a_watch() {
    let base = golden_json("space_plugins");
    match decode_daemon(&patched(&base, "/request", Some(json!(9)))).unwrap() {
        DaemonMessage::SpacePlugins(listing) => assert_eq!(listing.request, Some(RequestId(9))),
        other => panic!("expected space_plugins, got {other:?}"),
    }
}

#[test]
fn replies_need_every_field() {
    for (key, fields) in [
        ("panel_created", &["request", "space", "panel"][..]),
        (
            "setting_saved",
            &["request", "space", "key", "approved"][..],
        ),
    ] {
        let base = golden_json(key);
        for field in fields {
            daemon_detail(&patched(&base, &format!("/{field}"), None));
        }
    }
}

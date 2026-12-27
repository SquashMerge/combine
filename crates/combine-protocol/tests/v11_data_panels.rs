//! Protocol version 11: data panels. The plugin entry of `panels`, the result a client pulls with
//! `get_panel_result`, the execution manifest and its approval, the records fields of `panel`,
//! and the `result_gone` and `manifest_changed` errors.

mod common;

use combine_protocol::*;
use common::*;
use serde_json::json;

const PLUGIN_ENTRY: &str = r#"{"id":"issues","title":"Issues","renderer":"records","revision":12,"state":"validated","error":null,"created_by":{"type":"user"},"lifetime":"persistent","plugin":{"reference":"jira@1/issue-list","kind":{"id":"combine/issue","hash":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"},"refresh":{"policy":"interval","interval_secs":120},"manifest_hash":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","announcement":{"result_id":7,"generation":3,"descriptor_hash":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","record_type":"combine/issue@1","bytes":48213,"records":96,"errors":0,"records_capped":false,"as_of_ms":1796112000000,"finished_ms":1796112001234,"mark":"current"}}}"#;

fn plugin_entry() -> PanelSummary {
    PanelSummary {
        id: s("issues"),
        title: Some(s("Issues")),
        renderer: Renderer::Records,
        revision: 12,
        state: PanelState::Validated,
        error: None,
        created_by: Some(CreatedBy::User),
        lifetime: PanelLifetime::Persistent,
        plugin: Some(PluginPanel {
            reference: s("jira@1/issue-list"),
            kind: Some(PanelKind {
                id: s("combine/issue"),
                hash: s(HASH),
            }),
            refresh: Some(PanelRefresh {
                policy: RefreshKind::Interval,
                interval_secs: Some(120),
            }),
            manifest_hash: Some(s(HASH)),
            announcement: Some(ResultAnnouncement {
                result_id: 7,
                generation: 3,
                target_generation: None,
                descriptor_hash: s(HASH),
                record_type: s("combine/issue@1"),
                bytes: 48213,
                records: 96,
                errors: 0,
                records_capped: false,
                as_of_ms: 1_796_112_000_000,
                finished_ms: 1_796_112_001_234,
                mark: ResultMark::Current,
                fresh_publication: false,
                later_pages: Vec::new(),
                subject: None,
                changes: None,
            }),
            selection_empty: false,
            failed_generation: None,
            source_approval: None,
            worktree: None,
            topics: None,
        }),
        file: None,
        page: None,
    }
}

fn panels_with(entry: &str) -> String {
    format!(
        r#"{{"type":"panels","request":null,"space":"/Users/me/src/trellis","panels":[{entry}],"closed":[],"skipped":[],"error":null}}"#
    )
}

fn decoded_panels(json: &str) -> Panels {
    match decode_daemon(json) {
        Ok(DaemonMessage::Panels(m)) => m,
        other => panic!("expected panels, got {other:?}"),
    }
}

fn decoded_result(json: &str) -> PanelResult {
    match decode_daemon(json) {
        Ok(DaemonMessage::PanelResult(m)) => m,
        other => panic!("expected panel_result, got {other:?}"),
    }
}

fn decoded_panel(json: &str) -> Panel {
    match decode_daemon(json) {
        Ok(DaemonMessage::Panel(m)) => m,
        other => panic!("expected panel, got {other:?}"),
    }
}

#[test]
fn a_panels_entry_with_an_announcement_round_trips() {
    let json = panels_with(PLUGIN_ENTRY);
    let panels = decoded_panels(&json);
    assert_eq!(panels.panels, vec![plugin_entry()]);
    let again = DaemonMessage::Panels(panels).encode().unwrap();
    assert_eq!(again, control_frame(&json));
}

#[test]
fn a_local_changes_announcement_round_trips() {
    let changes = r#"{"base":"origin/main","commit":null,"branch":"topic","doing":"cherry_pick","conflicts":2,"new_files_left_out":1,"prefix":"app/"}"#;
    let entry = PLUGIN_ENTRY.replace(
        r#""mark":"current""#,
        &format!(r#""mark":"current","changes":{changes}"#),
    );
    let json = panels_with(&entry);
    let panels = decoded_panels(&json);
    let mut expected = plugin_entry();
    let announced = expected.plugin.as_mut().unwrap();
    announced.announcement.as_mut().unwrap().changes = Some(Box::new(ResultChanges {
        base: s("origin/main"),
        commit: None,
        branch: Some(s("topic")),
        doing: Some(GitOperation::CherryPick),
        conflicts: 2,
        new_files_left_out: 1,
        prefix: "app/".to_string(),
        worktree: None,
    }));
    assert_eq!(panels.panels, vec![expected]);
    let again = DaemonMessage::Panels(panels).encode().unwrap();
    assert_eq!(again, control_frame(&json));
}

#[test]
fn a_plugin_entry_may_have_nothing_announced_yet() {
    let bare = patched(
        &panels_with(PLUGIN_ENTRY),
        "/panels/0/plugin",
        Some(json!({
            "reference": "jira@1/issue-list",
            "kind": null,
            "refresh": null,
            "manifest_hash": null,
            "announcement": null,
        })),
    );
    let plugin = decoded_panels(&bare).panels.remove(0).plugin.unwrap();
    assert_eq!(plugin.kind, None);
    assert_eq!(plugin.refresh, None);
    assert_eq!(plugin.manifest_hash, None);
    assert_eq!(plugin.announcement, None);
}

#[test]
fn a_manual_refresh_has_a_null_interval() {
    let manual = patched(
        &panels_with(PLUGIN_ENTRY),
        "/panels/0/plugin/refresh",
        Some(json!({"policy": "manual", "interval_secs": null})),
    );
    let refresh = decoded_panels(&manual)
        .panels
        .remove(0)
        .plugin
        .unwrap()
        .refresh;
    assert_eq!(
        refresh,
        Some(PanelRefresh {
            policy: RefreshKind::Manual,
            interval_secs: None
        })
    );
}

#[test]
fn every_field_of_the_plugin_entry_is_required() {
    let base = panels_with(PLUGIN_ENTRY);
    daemon_detail(&patched(&base, "/panels/0/plugin", None));
    for field in [
        "reference",
        "kind",
        "refresh",
        "manifest_hash",
        "announcement",
    ] {
        daemon_detail(&patched(&base, &format!("/panels/0/plugin/{field}"), None));
    }
    for field in ["policy", "interval_secs"] {
        daemon_detail(&patched(
            &base,
            &format!("/panels/0/plugin/refresh/{field}"),
            None,
        ));
    }
    for field in [
        "result_id",
        "generation",
        "descriptor_hash",
        "record_type",
        "bytes",
        "records",
        "errors",
        "records_capped",
        "as_of_ms",
        "finished_ms",
        "mark",
    ] {
        daemon_detail(&patched(
            &base,
            &format!("/panels/0/plugin/announcement/{field}"),
            None,
        ));
    }
}

#[test]
fn nullable_kind_fields_reject_wrong_types() {
    let base = panels_with(PLUGIN_ENTRY);
    for bad in [
        json!(1),
        json!([]),
        json!(["combine/issue", HASH]),
        json!({"id":"combine/issue"}),
        json!({"id":1,"hash":HASH}),
    ] {
        daemon_detail(&patched(&base, "/panels/0/plugin/kind", Some(bad)));
    }
    let base = golden_json("panel_result");
    assert_eq!(
        decoded_result(&patched(&base, "/kind_hash", Some(json!(null)))).kind_hash,
        None
    );
    for bad in [json!(false), json!({"hash": HASH}), json!([])] {
        daemon_detail(&patched(&base, "/kind_hash", Some(bad)));
    }
}

#[test]
fn unknown_enum_values_are_malformed() {
    let base = panels_with(PLUGIN_ENTRY);
    daemon_detail(&patched(&base, "/panels/0/renderer", Some(json!("table"))));
    daemon_detail(&patched(
        &base,
        "/panels/0/plugin/refresh/policy",
        Some(json!("on_event")),
    ));
    daemon_detail(&patched(
        &base,
        "/panels/0/plugin/announcement/mark",
        Some(json!("unknown")),
    ));
    daemon_detail(&patched(
        &base,
        "/panels/0/plugin/announcement/changes",
        Some(json!({
            "base": "HEAD", "commit": null, "branch": null, "doing": "bisect",
            "conflicts": 0, "new_files_left_out": 0
        })),
    ));
}

#[test]
fn panel_result_round_trips_and_keeps_its_text() {
    let json = golden_json("panel_result");
    let reply = decoded_result(&json);
    assert_eq!(reply.result_id, 7);
    assert_eq!(reply.descriptor_hash, HASH);
    assert_eq!(reply.kind_hash.as_deref(), Some(HASH));
    assert_eq!(reply.result.as_str(), ISSUES_RESULT);
    assert_eq!(
        DaemonMessage::PanelResult(reply).encode().unwrap(),
        control_frame(&json)
    );
}

#[test]
fn a_result_keeps_its_exact_text() {
    let spaced = r#"[ 1,  {"a" :2} ]"#;
    let result = ResultJson::new(s(spaced)).unwrap();
    assert_eq!(result.as_str(), spaced);
    assert_eq!(result, ResultJson::new(s(spaced)).unwrap());
    assert_ne!(result, ResultJson::new(s("[1,{\"a\":2}]")).unwrap());
    let json = patched(
        &golden_json("panel_result"),
        "/result",
        Some(serde_json::from_str(spaced).unwrap()),
    );
    let reply = decoded_result(&json);
    assert_eq!(reply.result.as_str(), r#"[1,{"a":2}]"#);
    let message = golden_json("panel_result").replace(ISSUES_RESULT, spaced);
    assert_eq!(decoded_result(&message).result.as_str(), spaced);
}

#[test]
fn a_result_must_be_an_object_or_array() {
    for text in ["null", "7", r#""text""#, "true"] {
        match ResultJson::new(s(text)) {
            Err(DecodeError::BadJson { detail }) => {
                assert_eq!(detail, "a result must be a JSON object or array")
            }
            other => panic!("{text}: expected BadJson, got {other:?}"),
        }
        let json = golden_json("panel_result").replace(ISSUES_RESULT, text);
        assert!(
            daemon_detail(&json).starts_with("a result must be a JSON object or array"),
            "{text}"
        );
    }
    assert!(ResultJson::new(s("{")).is_err());
    assert!(ResultJson::new(s("[]")).is_ok());
}

#[test]
fn panel_result_needs_every_field() {
    let base = golden_json("panel_result");
    for field in [
        "request",
        "space",
        "panel",
        "result_id",
        "descriptor_hash",
        "kind_hash",
        "descriptor",
        "result",
        "appended",
        "lines_dropped",
    ] {
        daemon_detail(&patched(&base, &format!("/{field}"), None));
    }
    for field in ["record_type", "columns", "x_axis"] {
        daemon_detail(&patched(&base, &format!("/descriptor/{field}"), None));
    }
}

#[test]
fn a_row_descriptor_carries_columns_and_a_series_its_x_axis() {
    let base = golden_json("panel_result");
    let columns = json!([
        {"id": "name", "label": "Name", "type": "text"},
        {"id": "age", "label": "Age", "type": "number"},
    ]);
    let row = patched(&base, "/descriptor/columns", Some(columns));
    let descriptor = decoded_result(&row).descriptor;
    assert_eq!(descriptor.columns.as_ref().unwrap().len(), 2);
    assert_eq!(descriptor.columns.unwrap()[1].kind, ColumnKind::Number);
    let series = patched(&base, "/descriptor/x_axis", Some(json!("category")));
    assert_eq!(
        decoded_result(&series).descriptor.x_axis,
        Some(XAxis::Category)
    );
    daemon_detail(&patched(&base, "/descriptor/x_axis", Some(json!("log"))));
    daemon_detail(&patched(
        &base,
        "/descriptor/columns",
        Some(json!([{"id": "a", "label": "A", "type": "money"}])),
    ));
}

#[test]
fn get_panel_result_and_its_siblings_round_trip() {
    for (key, tag) in [
        ("get_panel_result", "get_panel_result"),
        ("get_execution_manifest", "get_execution_manifest"),
        ("approve_panel", "approve_panel"),
    ] {
        let (_, message, frame) = client_goldens()
            .into_iter()
            .find(|(k, _, _)| *k == key)
            .unwrap();
        assert_eq!(message.type_name(), tag);
        assert_eq!(message.encode().unwrap(), frame);
        assert_eq!(ClientMessage::decode(&frame).unwrap().0, message);
    }
    for (key, tag) in [
        ("panel_result", "panel_result"),
        ("execution_manifest", "execution_manifest"),
        ("panel_approved", "panel_approved"),
    ] {
        let (_, message, frame) = daemon_goldens()
            .into_iter()
            .find(|(k, _, _)| *k == key)
            .unwrap();
        assert_eq!(message.type_name(), tag);
        assert_eq!(message.encode().unwrap(), frame);
        assert_eq!(DaemonMessage::decode(&frame).unwrap().0, message);
        assert_eq!(message.stream_attachment(), None);
    }
}

#[test]
fn the_new_requests_need_every_field() {
    for (key, fields) in [
        (
            "get_panel_result",
            &["request", "space", "panel", "result_id"][..],
        ),
        ("get_execution_manifest", &["request", "space", "panel"][..]),
        (
            "approve_panel",
            &["request", "space", "panel", "manifest_hash"][..],
        ),
    ] {
        let base = golden_json(key);
        for field in fields {
            client_detail(&patched(&base, &format!("/{field}"), None));
        }
    }
    client_detail(&patched(
        &golden_json("get_panel_result"),
        "/result_id",
        Some(json!(-1)),
    ));
}

#[test]
fn the_manifest_reply_needs_every_field() {
    let base = golden_json("execution_manifest");
    for field in [
        "request",
        "space",
        "panel",
        "manifest_hash",
        "approved",
        "manifest",
        "params",
        "unapproved_settings",
        "also",
        "every_space",
    ] {
        daemon_detail(&patched(&base, &format!("/{field}"), None));
    }
    for field in ["name", "value", "from", "setting"] {
        daemon_detail(&patched(&base, &format!("/params/0/{field}"), None));
    }
    daemon_detail(&patched(&base, "/params/0/from", Some(json!("env"))));
    match decode_daemon(&base) {
        Ok(DaemonMessage::ExecutionManifest(manifest)) => {
            assert_eq!(manifest.params[0].from, ParamSource::Setting);
            assert_eq!(manifest.params[1].setting, None);
        }
        other => panic!("expected execution_manifest, got {other:?}"),
    }
}

#[test]
fn a_records_panel_reply_carries_its_descriptor_and_result() {
    let base = golden_json("panel");
    let json = patched(
        &patched(
            &patched(&base, "/renderer", Some(json!("records"))),
            "/descriptor",
            Some(json!({"record_type": "combine/issue@1", "columns": null, "x_axis": null})),
        ),
        "/result",
        Some(serde_json::from_str(ISSUES_RESULT).unwrap()),
    );
    let panel = decoded_panel(&json);
    assert_eq!(panel.renderer, Renderer::Records);
    let kept: serde_json::Value = serde_json::from_str(panel.result.unwrap().as_str()).unwrap();
    assert_eq!(
        kept,
        serde_json::from_str::<serde_json::Value>(ISSUES_RESULT).unwrap()
    );
    assert_eq!(panel.descriptor.unwrap().record_type, "combine/issue@1");
    daemon_detail(&patched(&base, "/descriptor", None));
    daemon_detail(&patched(&base, "/result", None));
    let plain = decoded_panel(&base);
    assert_eq!((plain.descriptor, plain.result), (None, None));
}

#[test]
fn the_v11_codes_round_trip() {
    for key in ["result_gone_error", "manifest_changed_error"] {
        let (_, message, frame) = daemon_goldens()
            .into_iter()
            .find(|(k, _, _)| *k == key)
            .unwrap();
        assert_eq!(message.encode().unwrap(), frame);
        assert_eq!(DaemonMessage::decode(&frame).unwrap().0, message);
    }
}

#[test]
fn closed_records_panels_list_their_renderer() {
    let base = golden_json("panels");
    let json = patched(&base, "/closed/0/renderer", Some(json!("records")));
    assert_eq!(decoded_panels(&json).closed[0].renderer, Renderer::Records);
}

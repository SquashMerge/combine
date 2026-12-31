#![cfg(feature = "test-support")]
//! `create_panel` with renderer `records` over a real MCP channel: the panel it makes, and each
//! argument it refuses.

#[macro_use]
mod mcp_era;
mod common;
mod daemon_support;
mod mcp_support;
mod panel_support;

use combine_protocol::{CreatedBy, PanelState, Renderer};
use combined::model::{Lifetime, PanelBody};
use mcp_era::Era;
use mcp_support::{cwd_caller, wire_options, McpWire};
use panel_support::PanelRig;
use serde_json::{json, Value};

const FIELDS_RULE: &str = "records, columns, x_axis and y_axis go only with renderer records";

fn rig_and_wire(era: Era) -> (PanelRig, McpWire) {
    let rig = PanelRig::with_options(wire_options());
    rig.spawn_terminal();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), era);
    wire.wait_loaded();
    (rig, wire)
}

fn log_envelope() -> Value {
    json!({
        "type": "combine/log@1",
        "records": [{"at": "2023-11-14T22:00:00Z", "text": "hello"}],
        "as_of": "2023-11-14T22:13:20.000Z",
        "errors": [],
    })
}

fn row_envelope() -> Value {
    json!({
        "type": "combine/row@1",
        "records": [{"key": "a", "cells": {"name": "one"}}],
        "as_of": "2023-11-14T22:13:20.000Z",
        "errors": [],
    })
}

fn columns() -> Value {
    json!([{"id": "name", "label": "Name", "type": "text"}])
}

/// Asserts `arguments` are refused with `code` and `field`, and returns the message.
fn refused(wire: &mut McpWire, arguments: Value, code: &str, field: Option<&str>) -> String {
    let result = wire.tool("create_panel", arguments.clone());
    assert_eq!(result.code(), code, "{arguments}: {:?}", result.body);
    assert_eq!(
        result.body["error"]["field"].as_str(),
        field,
        "{arguments}: {:?}",
        result.body
    );
    result.body["error"]["message"].as_str().unwrap().to_owned()
}

fn a_records_panel_is_made_validated_scratch_and_unplaced(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let created = wire.tool(
        "create_panel",
        json!({"renderer": "records", "records": log_envelope(), "id": "rec", "title": "Log"}),
    );
    assert!(!created.is_error, "{:?}", created.body);
    assert_eq!(created.body["panel"], "rec");
    assert_eq!(created.body["state"], "validated");

    let (view, _) = rig.wait_state("rec", PanelState::Validated);
    assert_eq!(view.lifetime, Lifetime::Scratch);
    assert_eq!(view.file.body, PanelBody::Static(Renderer::Records));
    assert_eq!(view.file.placement, None);
    assert_eq!(view.file.title.as_deref(), Some("Log"));
    assert!(matches!(
        view.file.created_by,
        Some(CreatedBy::Agent { .. })
    ));
    let listed = wire.tool("list_panels", json!({}));
    assert_eq!(listed.body["panels"][0]["renderer"], "records");
    assert_eq!(listed.body["panels"][0]["lifetime"], "scratch");
    assert_eq!(listed.body["panels"][0]["state"], "validated");
    assert_eq!(listed.body["panels"][0]["placement"], Value::Null);
}

both_eras!(a_records_panel_is_made_validated_scratch_and_unplaced);

fn a_row_records_panel_takes_columns_and_a_series_takes_x_axis(era: Era) {
    let (_rig, mut wire) = rig_and_wire(era);
    let rows = wire.tool(
        "create_panel",
        json!({"renderer": "records", "records": row_envelope(), "columns": columns(), "lifetime": "scratch"}),
    );
    assert!(!rows.is_error, "{:?}", rows.body);
    assert_eq!(rows.body["state"], "validated");
    let series = wire.tool(
        "create_panel",
        json!({
            "renderer": "records",
            "records": {
                "type": "combine/series@1",
                "records": [{"x": "2023-11-14T22:00:00Z", "series": "a", "y": 1}],
                "as_of": "2023-11-14T22:13:20.000Z",
                "errors": [],
            },
            "x_axis": "time",
            "y_axis": {"min": 0, "max": 100},
        }),
    );
    assert!(!series.is_error, "{:?}", series.body);
    assert_eq!(series.body["state"], "validated");
}

both_eras!(a_row_records_panel_takes_columns_and_a_series_takes_x_axis);

fn a_repeated_idempotency_key_returns_the_panel_and_writes_nothing(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let arguments =
        json!({"renderer": "records", "records": log_envelope(), "idempotency_key": "k"});
    let first = wire.tool("create_panel", arguments.clone());
    assert!(!first.is_error, "{:?}", first.body);
    let id = first.body["panel"].as_str().unwrap().to_owned();
    let (before, _) = rig.wait_state(&id, PanelState::Validated);
    let again = wire.tool("create_panel", arguments);
    assert_eq!(again.body, first.body);
    assert_eq!(rig.list_ids(), std::slice::from_ref(&id));
    let (after, _) = rig.wait_state(&id, PanelState::Validated);
    assert_eq!(after, before);
}

both_eras!(a_repeated_idempotency_key_returns_the_panel_and_writes_nothing);

fn a_records_panel_refuses_what_it_does_not_take(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let records = log_envelope();
    let message = refused(
        &mut wire,
        json!({"renderer": "records", "records": records, "content": "x"}),
        "invalid_arguments",
        None,
    );
    assert_eq!(message, "a records panel takes records, not content");
    refused(
        &mut wire,
        json!({"renderer": "records", "records": records, "params": {}}),
        "invalid_arguments",
        None,
    );
    let message = refused(
        &mut wire,
        json!({"renderer": "records", "records": records, "placement": "main"}),
        "invalid_field",
        Some("placement"),
    );
    assert_eq!(
        message,
        "a records panel opens over the window, not in a tile"
    );
    let message = refused(
        &mut wire,
        json!({"renderer": "records", "records": records, "lifetime": "persistent"}),
        "invalid_field",
        Some("lifetime"),
    );
    assert_eq!(
        message,
        "a records panel is a scratch panel; the user pins it to keep it"
    );
    for arguments in [
        json!({"renderer": "records"}),
        json!({"renderer": "records", "records": "text"}),
        json!({"renderer": "records", "records": [1]}),
        json!({"renderer": "records", "records": {"records": []}}),
    ] {
        let message = refused(&mut wire, arguments, "invalid_field", Some("records"));
        assert_eq!(
            message,
            "records must be a result envelope {type, records, as_of, errors}"
        );
    }
    assert!(rig.list_ids().is_empty());
}

both_eras!(a_records_panel_refuses_what_it_does_not_take);

fn the_records_check_refuses_as_a_field(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let mut bad = log_envelope();
    bad["records"] = json!([{"at": "2023-11-14T22:00:00Z"}]);
    refused(
        &mut wire,
        json!({"renderer": "records", "records": bad}),
        "invalid_field",
        Some("records"),
    );
    let mut unknown = log_envelope();
    unknown["type"] = json!("combine/nope@1");
    let says = refused(
        &mut wire,
        json!({"renderer": "records", "records": unknown}),
        "invalid_field",
        Some("records"),
    );
    assert!(
        says.contains("combine/diff@1 and combine/object@1"),
        "{says}"
    );
    assert!(!says.contains("combine/page@1"), "no panel is made of one");
    refused(
        &mut wire,
        json!({"renderer": "records", "records": row_envelope()}),
        "invalid_field",
        Some("columns"),
    );
    refused(
        &mut wire,
        json!({"renderer": "records", "records": log_envelope(), "columns": columns()}),
        "invalid_field",
        Some("columns"),
    );
    refused(
        &mut wire,
        json!({"renderer": "records", "records": row_envelope(), "columns": [
            {"id": "name", "label": "Name", "type": "text", "highlight": true},
        ]}),
        "invalid_arguments",
        None,
    );
    refused(
        &mut wire,
        json!({"renderer": "records", "records": log_envelope(), "x_axis": "time"}),
        "invalid_field",
        Some("x_axis"),
    );
    refused(
        &mut wire,
        json!({"renderer": "records", "records": log_envelope(), "y_axis": {"min": 0, "max": 1}}),
        "invalid_field",
        Some("y_axis"),
    );
    assert!(rig.list_ids().is_empty());
}

both_eras!(the_records_check_refuses_as_a_field);

fn records_columns_and_x_axis_go_only_with_renderer_records(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    for renderer in ["markdown", "mermaid"] {
        for extra in [
            json!({"records": log_envelope()}),
            json!({"columns": columns()}),
            json!({"x_axis": "time"}),
            json!({"y_axis": {"min": 0, "max": 1}}),
        ] {
            let mut arguments = json!({"renderer": renderer, "content": "x"});
            arguments
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let message = refused(&mut wire, arguments, "invalid_arguments", None);
            assert_eq!(message, FIELDS_RULE);
        }
    }
    assert!(rig.list_ids().is_empty());
}

both_eras!(records_columns_and_x_axis_go_only_with_renderer_records);

fn records_columns_and_x_axis_are_refused_on_the_plugin_form(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    for extra in [
        json!({"records": log_envelope()}),
        json!({"columns": columns()}),
        json!({"x_axis": "time"}),
        json!({"y_axis": {"min": 0, "max": 1}}),
    ] {
        let mut arguments = json!({"plugin": "jira@1/list"});
        arguments
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let message = refused(&mut wire, arguments, "invalid_arguments", None);
        assert_eq!(message, FIELDS_RULE);
    }
    assert!(rig.list_ids().is_empty());
}

both_eras!(records_columns_and_x_axis_are_refused_on_the_plugin_form);

#[test]
fn a_records_create_carries_no_placement_note() {
    let (_rig, mut wire) = rig_and_wire(Era::Legacy);
    let created = wire.tool(
        "create_panel",
        json!({"renderer": "records", "records": log_envelope(), "id": "rec"}),
    );
    assert!(!created.is_error, "{:?}", created.body);
    assert_eq!(created.body["state"], "validated");
    assert_eq!(created.body.get("placement_note"), None);
}

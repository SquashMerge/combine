//! Checking parameter values and resolving a panel's parameters.

use std::collections::BTreeMap;

use combined::core::{
    check_panel_params, check_value, resolve_params, ParamLevel, ParamsProblem, ProblemCode,
    SettingsInput,
};
use combined::model::{parse_plugin_manifest, parse_space_settings, ParamSchema, SpaceSettings};
use serde_json::{json, Value};

fn schema(properties: Value, required: Value) -> ParamSchema {
    let manifest = json!({ "version": 1, "name": "jira", "release": "1.0.0", "panels": { "p": {
        "title": "P", "produces": "combine/log@1", "loader": "l.js",
        "params": { "type": "object", "additionalProperties": false,
            "required": required, "properties": properties } } } });
    parse_plugin_manifest(manifest.to_string().as_bytes())
        .unwrap()
        .panels
        .remove("p")
        .unwrap()
        .params
}

fn jira() -> ParamSchema {
    schema(
        json!({
            "project": { "type": "string", "pattern": "^[A-Z]+$", "x-combine-setting": "jira.project" },
            "jql": { "type": "string", "maxLength": 10, "default": "open" },
            "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 100 } }),
        json!(["project"]),
    )
}

fn settings(values: Value) -> SpaceSettings {
    parse_space_settings(
        json!({ "version": 1, "settings": values })
            .to_string()
            .as_bytes(),
    )
    .unwrap()
}

fn map(values: Value) -> BTreeMap<String, Value> {
    values
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn problem(
    result: Result<combined::core::ParamResolution, ParamsProblem>,
) -> (ProblemCode, Option<&'static str>, Option<String>, String) {
    let problem = result.unwrap_err();
    (
        problem.code,
        problem.level.map(ParamLevel::as_str),
        problem.param,
        problem.message,
    )
}

#[test]
fn resolution_takes_panel_then_setting_then_default() {
    let schema = jira();
    let loaded = settings(json!({ "jira.project": "SET", "jira.unused": 1 }));
    let resolved = resolve_params(
        &schema,
        &map(json!({ "project": "PANEL", "limit": 5 })),
        SettingsInput::Loaded(&loaded),
    )
    .unwrap();
    let view: Vec<_> = resolved
        .params
        .iter()
        .map(|p| {
            (
                p.name.as_str(),
                p.value.clone(),
                p.from.as_str(),
                p.setting.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        view,
        [
            ("jql", json!("open"), "default", None),
            ("limit", json!(5), "panel", None),
            ("project", json!("PANEL"), "panel", None),
        ]
    );
    // A panel value means the setting wasn't read.
    assert!(resolved.settings_read.is_empty());
    assert_eq!(
        resolved.json,
        r#"{"jql":"open","limit":5,"project":"PANEL"}"#
    );

    let resolved =
        resolve_params(&schema, &BTreeMap::new(), SettingsInput::Loaded(&loaded)).unwrap();
    let project = resolved
        .params
        .iter()
        .find(|p| p.name == "project")
        .unwrap();
    assert_eq!(
        (
            project.value.clone(),
            project.from,
            project.setting.as_deref()
        ),
        (json!("SET"), ParamLevel::Setting, Some("jira.project"))
    );
    assert_eq!(
        resolved.settings_read,
        map(json!({ "jira.project": "SET" }))
    );
    assert_eq!(
        resolved
            .params
            .iter()
            .find(|p| p.name == "limit")
            .unwrap()
            .from,
        ParamLevel::Default
    );

    // A missing file and a file without the key both leave the key unset.
    let empty = settings(json!({}));
    for input in [SettingsInput::Missing, SettingsInput::Loaded(&empty)] {
        let (code, level, param, message) =
            problem(resolve_params(&schema, &BTreeMap::new(), input));
        assert_eq!(
            (code, level, param.as_deref()),
            (ProblemCode::InvalidParams, None, Some("project"))
        );
        assert_eq!(message, "params.project is required and neither the panel, a space setting nor a default gives it");
    }
    // An optional parameter with no value is left out.
    let loose = schema_of_one(json!({ "type": "string" }), json!([]));
    let resolved = resolve_params(&loose, &BTreeMap::new(), SettingsInput::Missing).unwrap();
    assert!(resolved.params.is_empty());
    assert_eq!(resolved.json, "{}");
}

fn schema_of_one(property: Value, required: Value) -> ParamSchema {
    schema(json!({ "x": property }), required)
}

#[test]
fn an_invalid_value_names_its_level_and_never_falls_through() {
    let schema = jira();
    let good = settings(json!({ "jira.project": "OK" }));
    // An invalid panel value, with a valid setting and a valid default.
    let (code, level, param, message) = problem(resolve_params(
        &schema,
        &map(json!({ "project": "bad" })),
        SettingsInput::Loaded(&good),
    ));
    assert_eq!(
        (code, level, param.as_deref()),
        (ProblemCode::InvalidParams, Some("panel"), Some("project"))
    );
    assert_eq!(
        message,
        "params.project doesn't match its pattern (from the panel)"
    );
    // An invalid setting with a valid default.
    let bad = settings(json!({ "jira.project": "bad" }));
    let (_, level, param, message) = problem(resolve_params(
        &schema,
        &BTreeMap::new(),
        SettingsInput::Loaded(&bad),
    ));
    assert_eq!(
        (level, param.as_deref()),
        (Some("setting"), Some("project"))
    );
    assert_eq!(
        message,
        "params.project doesn't match its pattern (from the space setting jira.project)"
    );
    let with_default = schema_of_one(
        json!({ "type": "integer", "minimum": 1, "default": 5, "x-combine-setting": "a.b" }),
        json!([]),
    );
    let low = settings(json!({ "a.b": 0 }));
    let (_, level, _, message) = problem(resolve_params(
        &with_default,
        &BTreeMap::new(),
        SettingsInput::Loaded(&low),
    ));
    assert_eq!(level, Some("setting"));
    assert_eq!(message, "params.x is below 1 (from the space setting a.b)");
    // An invalid default.
    let broken = schema_of_one(
        json!({ "type": "integer", "minimum": 10, "default": 5 }),
        json!([]),
    );
    let (_, level, _, message) = problem(resolve_params(
        &broken,
        &BTreeMap::new(),
        SettingsInput::Missing,
    ));
    assert_eq!(level, Some("default"));
    assert_eq!(message, "params.x is below 10 (from the default)");
    // A missing required value has no level.
    let required = schema_of_one(json!({ "type": "string" }), json!(["x"]));
    let (_, level, param, _) = problem(resolve_params(
        &required,
        &BTreeMap::new(),
        SettingsInput::Missing,
    ));
    assert_eq!((level, param.as_deref()), (None, Some("x")));
    // A valid setting doesn't rescue an invalid panel value.
    let (_, level, _, _) = problem(resolve_params(
        &with_default,
        &map(json!({ "x": 0 })),
        SettingsInput::Loaded(&settings(json!({ "a.b": 7 }))),
    ));
    assert_eq!(level, Some("panel"));
}

fn prop(property: Value) -> combined::model::ParamProperty {
    schema_of_one(property, json!([]))
        .properties
        .remove("x")
        .unwrap()
}

#[test]
fn values_are_checked_against_every_keyword() {
    let ok = |property: Value, value: Value| check_value(&prop(property), &value);
    let why = |property: Value, value: Value| check_value(&prop(property), &value).unwrap_err();
    assert_eq!(
        why(json!({ "type": "string" }), json!(1)),
        "must be a string"
    );
    assert_eq!(
        why(json!({ "type": "string" }), Value::Null),
        "must be a string"
    );
    assert_eq!(
        why(json!({ "type": "integer" }), json!(5.0)),
        "must be an integer"
    );
    assert_eq!(
        why(json!({ "type": "integer" }), json!("5")),
        "must be an integer"
    );
    assert!(ok(json!({ "type": "integer" }), json!(5)).is_ok());
    assert!(ok(json!({ "type": "integer" }), json!(u64::MAX)).is_ok());
    assert_eq!(
        why(json!({ "type": "number" }), json!("1")),
        "must be a number"
    );
    assert!(ok(json!({ "type": "number" }), json!(1.5)).is_ok());
    assert_eq!(
        why(json!({ "type": "boolean" }), json!(1)),
        "must be true or false"
    );
    assert_eq!(
        why(json!({ "type": "boolean" }), json!([true])),
        "must be true or false"
    );
    assert_eq!(
        why(json!({ "type": "string" }), json!("x".repeat(4097))),
        "is over 4096 bytes"
    );
    // The cap counts JSON escapes: 683 control characters cost 6 bytes each.
    assert_eq!(
        why(json!({ "type": "string" }), json!("\u{1}".repeat(683))),
        "is over 4096 bytes"
    );
    assert!(ok(json!({ "type": "string" }), json!("x".repeat(4096))).is_ok());
    assert_eq!(
        why(json!({ "type": "string", "enum": ["a", "b"] }), json!("c")),
        "must be one of the values its enum lists"
    );
    assert!(ok(json!({ "type": "string", "enum": ["a", "b"] }), json!("b")).is_ok());
    assert_eq!(
        why(json!({ "type": "integer", "enum": [1, 2] }), json!(3)),
        "must be one of the values its enum lists"
    );
    assert_eq!(
        why(json!({ "type": "string", "const": "a" }), json!("b")),
        "must be its const value"
    );
    assert!(ok(json!({ "type": "boolean", "const": true }), json!(true)).is_ok());
    assert_eq!(
        why(json!({ "type": "string", "minLength": 3 }), json!("ab")),
        "is shorter than 3 bytes"
    );
    assert_eq!(
        why(json!({ "type": "string", "maxLength": 3 }), json!("abcd")),
        "is longer than 3 bytes"
    );
    assert!(ok(
        json!({ "type": "string", "minLength": 3, "maxLength": 3 }),
        json!("abc")
    )
    .is_ok());
    // Length counts the bytes between the quotes of the JSON encoding.
    assert_eq!(
        why(json!({ "type": "string", "maxLength": 3 }), json!("a\"b")),
        "is longer than 3 bytes"
    );
    assert_eq!(
        why(
            json!({ "type": "string", "maxLength": 3 }),
            json!("\u{e9}\u{e9}")
        ),
        "is longer than 3 bytes"
    );
    assert_eq!(
        why(json!({ "type": "integer", "minimum": 1 }), json!(0)),
        "is below 1"
    );
    assert_eq!(
        why(json!({ "type": "integer", "maximum": 5 }), json!(6)),
        "is above 5"
    );
    assert!(ok(
        json!({ "type": "integer", "minimum": 1, "maximum": 5 }),
        json!(5)
    )
    .is_ok());
    assert!(ok(json!({ "type": "integer", "minimum": -5 }), json!(-5)).is_ok());
    assert_eq!(
        why(json!({ "type": "integer", "maximum": 5 }), json!(u64::MAX)),
        "is above 5"
    );
    assert_eq!(
        why(json!({ "type": "number", "minimum": 0.5 }), json!(0.25)),
        "is below 0.5"
    );
    assert_eq!(
        why(json!({ "type": "number", "maximum": 1.5 }), json!(2)),
        "is above 1.5"
    );
    assert!(ok(
        json!({ "type": "number", "minimum": 0.5, "maximum": 1.5 }),
        json!(1.5)
    )
    .is_ok());
    assert_eq!(
        why(json!({ "type": "string", "pattern": "^a+$" }), json!("b")),
        "doesn't match its pattern"
    );
    // The pattern is unanchored, as JSON Schema's is.
    assert!(ok(json!({ "type": "string", "pattern": "b" }), json!("abc")).is_ok());
    assert_eq!(
        why(
            json!({ "type": "string", "format": "date-time" }),
            json!("2024-01-01")
        ),
        "isn't an RFC 3339 date-time"
    );
    assert!(ok(
        json!({ "type": "string", "format": "date-time" }),
        json!("2024-01-01T00:00:00Z")
    )
    .is_ok());
    assert_eq!(
        why(
            json!({ "type": "string", "format": "uri" }),
            json!("ftp://x/y")
        ),
        "isn't an https or http URL"
    );
    assert!(ok(
        json!({ "type": "string", "format": "uri" }),
        json!("https://example.com/x")
    )
    .is_ok());
    // The first failing check wins: the type before the enum, the enum before the length.
    assert_eq!(
        why(
            json!({ "type": "string", "enum": ["abcd"], "maxLength": 2 }),
            json!("abcd")
        ),
        "is longer than 2 bytes"
    );
    assert_eq!(
        why(
            json!({ "type": "string", "enum": ["a"], "maxLength": 2 }),
            json!("abcd")
        ),
        "must be one of the values its enum lists"
    );
}

#[test]
fn unknown_panel_keys_are_invalid_at_the_panel_level() {
    let schema = jira();
    let panel = map(json!({ "project": "OK", "nope": 1 }));
    let (code, level, param, message) =
        problem(resolve_params(&schema, &panel, SettingsInput::Missing));
    assert_eq!(
        (code, level, param),
        (ProblemCode::InvalidParams, Some("panel"), None)
    );
    assert_eq!(message, "params has a value the panel type doesn't declare");
    let error = check_panel_params(&schema, &panel).unwrap_err();
    assert_eq!(
        (error.code, error.level, error.param),
        (ProblemCode::InvalidParams, Some(ParamLevel::Panel), None)
    );
    // check_panel_params looks at panel values only: a missing required value passes.
    assert!(check_panel_params(&schema, &BTreeMap::new()).is_ok());
    assert!(check_panel_params(&schema, &map(json!({ "limit": 3 }))).is_ok());
    let error = check_panel_params(&schema, &map(json!({ "limit": 0 }))).unwrap_err();
    assert_eq!(error.message, "params.limit is below 1 (from the panel)");
    assert_eq!(error.param.as_deref(), Some("limit"));
}

#[test]
fn resolved_params_over_16_kib_are_refused() {
    let many: serde_json::Map<String, Value> = (0..5)
        .map(|i| {
            (
                format!("p{i}"),
                json!({ "type": "string", "default": "x".repeat(3_500) }),
            )
        })
        .collect();
    let big = schema(Value::Object(many), json!([]));
    let (code, level, param, message) = problem(resolve_params(
        &big,
        &BTreeMap::new(),
        SettingsInput::Missing,
    ));
    assert_eq!(
        (code, level, param),
        (ProblemCode::InvalidParams, None, None)
    );
    assert!(
        message.starts_with("the resolved params are 17"),
        "{message}"
    );
    assert!(
        message.ends_with(" bytes of JSON text; the limit is 16384"),
        "{message}"
    );
    let fits: serde_json::Map<String, Value> = (0..4)
        .map(|i| {
            (
                format!("p{i}"),
                json!({ "type": "string", "default": "x".repeat(3_500) }),
            )
        })
        .collect();
    let resolved = resolve_params(
        &schema(Value::Object(fits), json!([])),
        &BTreeMap::new(),
        SettingsInput::Missing,
    )
    .unwrap();
    assert!(resolved.json.len() <= 16_384);
}

#[test]
fn an_unusable_settings_file_fails_only_panels_that_read_it() {
    let schema = jira();
    let input = SettingsInput::Unusable("settings.json must be an object whose version is 1");
    // `project` reads a setting and has no panel value.
    let error = resolve_params(&schema, &BTreeMap::new(), input).unwrap_err();
    assert_eq!(error.code, ProblemCode::SettingsUnusable);
    assert_eq!(error.code.as_str(), "settings_unusable");
    assert_eq!(
        error.message,
        "the space settings can't be used: settings.json must be an object whose version is 1"
    );
    assert_eq!(
        (
            error.param.as_deref(),
            error.level,
            error.setting.as_deref()
        ),
        (
            Some("project"),
            Some(ParamLevel::Setting),
            Some("jira.project")
        )
    );
    // A panel value for it, or a schema that binds no setting, never reads the file.
    assert!(resolve_params(&schema, &map(json!({ "project": "OK" })), input).is_ok());
    let unbound = schema_of_one(json!({ "type": "string", "default": "d" }), json!([]));
    assert!(resolve_params(&unbound, &BTreeMap::new(), input).is_ok());
}

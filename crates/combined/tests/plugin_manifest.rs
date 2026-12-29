//! plugin.json: the strict parse, the three phases of checks, the plugin hash and the grammars.

use combined::core::check_plugin;
use combined::model::{
    check_file_budgets, check_loader_files, file_list_text, parse_plugin_manifest, parse_strict,
    plugin_hash, valid_param_name, valid_plugin_path, valid_settings_key, KindRef,
    ManifestErrorKind, ParamKind, PluginRef, RefreshPolicy, Release, StrictJsonError,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn base() -> Value {
    json!({
        "version": 1, "name": "jira", "release": "1.2.0", "description": "Jira issues",
        "capabilities": { "cli": ["jira-search", "gh"] },
        "panels": { "issue-list": {
            "title": "Issues", "produces": "combine/issue@1", "min_minor": 0,
            "loader": "panels/issue-list/loader.js",
            "refresh": { "interval_secs": 120 },
            "paging": { "mode": "snapshot", "key": "/ref" },
            "params": { "type": "object", "additionalProperties": false, "required": ["project"],
                "properties": {
                    "project": { "type": "string", "title": "Jira project",
                        "pattern": "^[A-Z][A-Z0-9_]{0,31}$", "x-combine-setting": "jira.project" },
                    "jql": { "type": "string", "maxLength": 1024, "default": "statusCategory != Done" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 100 } } } } }
    })
}

fn parse(value: &Value) -> Result<combined::model::PluginManifest, (ManifestErrorKind, String)> {
    parse_plugin_manifest(value.to_string().as_bytes()).map_err(|error| (error.kind, error.detail))
}

fn with(edit: impl FnOnce(&mut Value)) -> Value {
    let mut value = base();
    edit(&mut value);
    value
}

fn panel(value: &mut Value) -> &mut Value {
    &mut value["panels"]["issue-list"]
}

#[test]
fn the_manifest_parser_without_a_schema_checker_cannot_accept_events() {
    assert!(parse(&base()).unwrap().events.is_empty());
    let value = with(|plugin| {
        plugin["events"] = json!({
            "changed": {"description":"Changed","schema":{"type":"object"},"emitters":["loader"]},
        });
    });
    let (kind, detail) = parse(&value).unwrap_err();
    assert_eq!(kind, ManifestErrorKind::Events);
    assert_eq!(detail, "events.changed.schema: no event schema checker");
}

fn prop<'a>(value: &'a mut Value, name: &str) -> &'a mut Value {
    &mut value["panels"]["issue-list"]["params"]["properties"][name]
}

#[test]
fn a_valid_manifest_parses_every_field() {
    let manifest = parse(&base()).unwrap();
    assert_eq!(manifest.name, "jira");
    assert_eq!(
        manifest.release,
        Release {
            major: 1,
            minor: 2,
            patch: 0
        }
    );
    assert_eq!(manifest.description.as_deref(), Some("Jira issues"));
    assert_eq!(manifest.capabilities, ["gh", "jira-search"]);
    assert!(manifest.mcp_capabilities.is_empty());
    let issue = &manifest.panels["issue-list"];
    assert_eq!(issue.title, "Issues");
    assert_eq!(issue.produces.as_deref(), Some("combine/issue@1"));
    assert_eq!(issue.min_minor, 0);
    assert_eq!(issue.loader, "panels/issue-list/loader.js");
    assert_eq!(issue.refresh, RefreshPolicy::Interval { secs: 120 });
    assert_eq!(
        issue.paging,
        Some(json!({ "mode": "snapshot", "key": "/ref" }))
    );
    assert!(issue.columns.is_none() && issue.x_axis.is_none());
    assert_eq!(
        issue.params.required.iter().collect::<Vec<_>>(),
        ["project"]
    );
    let project = &issue.params.properties["project"];
    assert_eq!(project.kind, ParamKind::String);
    assert_eq!(project.title.as_deref(), Some("Jira project"));
    assert_eq!(project.setting.as_deref(), Some("jira.project"));
    assert_eq!(
        project.pattern.as_ref().unwrap().text,
        "^[A-Z][A-Z0-9_]{0,31}$"
    );
    let limit = &issue.params.properties["limit"];
    assert_eq!(limit.kind, ParamKind::Integer);
    assert_eq!(limit.minimum, Some(1.into()));
    assert_eq!(limit.maximum, Some(500.into()));
    assert_eq!(limit.default, Some(json!(100)));
    assert_eq!(issue.params.properties["jql"].max_length, Some(1024));
    assert_eq!(check_plugin(&manifest), Ok(()));

    let minimal = json!({ "version": 1, "name": "a", "release": "0.0.1", "panels": { "p": {
        "title": "P", "produces": "combine/log@1", "loader": "l.js" } } });
    let minimal = parse(&minimal).unwrap();
    assert!(minimal.capabilities.is_empty() && minimal.description.is_none());
    assert!(minimal.mcp_capabilities.is_empty());
    assert_eq!(minimal.panels["p"].refresh, RefreshPolicy::Manual);
    assert!(minimal.panels["p"].params.properties.is_empty());
}

#[test]
fn mcp_only_capabilities_are_sorted_and_keep_exact_names() {
    let value = with(|v| {
        v["capabilities"] = json!({ "mcp": ["z/search", "9/issue.read", "9/Issue.Read"] });
    });
    let manifest = parse(&value).unwrap();
    assert!(manifest.capabilities.is_empty());
    assert_eq!(
        manifest.mcp_capabilities,
        ["9/Issue.Read", "9/issue.read", "z/search"]
    );
    assert_eq!(check_plugin(&manifest), Ok(()));
}

#[test]
fn mcp_tools_alone_use_the_same_capability_limit() {
    let plugin = |count| {
        with(|v| {
            v["capabilities"] = json!({
                "mcp": (0..count).map(|i| format!("s/t{i}")).collect::<Vec<_>>(),
            });
        })
    };
    assert_eq!(parse(&plugin(64)).unwrap().mcp_capabilities.len(), 64);
    assert_eq!(
        parse(&plugin(65)).unwrap_err(),
        (
            ManifestErrorKind::Capabilities,
            "capabilities holds 65 CLI labels and MCP tools in all; the limit is 64".into()
        )
    );
}

#[test]
fn an_on_event_refresh_parses_checks_and_refuses_as_d2_says() {
    let on_event = json!([
        { "topic": "terminal.*" },
        { "topic": "agent/build", "schema": { "type": "object" } }
    ]);
    let manifest = parse(&with(|v| {
        panel(v)["refresh"] = json!({ "on_event": on_event })
    }))
    .unwrap();
    let RefreshPolicy::OnEvent { triggers } = &manifest.panels["issue-list"].refresh else {
        panic!("expected an on_event policy");
    };
    assert_eq!(triggers.len(), 2);
    assert_eq!(triggers[0].topic, "terminal.*");
    assert!(triggers[0].schema.is_none());
    assert_eq!(triggers[1].schema, Some(json!({ "type": "object" })));
    check_plugin(&manifest).unwrap();

    let refused = |on_event: Value| {
        let manifest = parse(&with(|v| {
            panel(v)["refresh"] = json!({ "on_event": on_event })
        }))
        .unwrap();
        let error = check_plugin(&manifest).unwrap_err();
        (error.kind, error.detail)
    };
    assert_eq!(
        refused(json!([{ "topic": "agent/build" }])),
        (ManifestErrorKind::Panel, "panels.issue-list.refresh.on_event[0] listens to agent/ topics, so it must give the schema their payloads must pass".to_owned())
    );
    assert_eq!(
        refused(json!([{ "topic": "terminal.*", "schema": { "type": "object" } }])),
        (ManifestErrorKind::Panel, "panels.issue-list.refresh.on_event[0] listens to built-in topics, whose payloads are fixed, so it must not give a schema".to_owned())
    );

    let both = with(|v| {
        panel(v)["refresh"] =
            json!({ "interval_secs": 120, "on_event": [{ "topic": "terminal.*" }] });
    });
    assert_eq!(
        parse(&both).unwrap_err(),
        (
            ManifestErrorKind::Panel,
            "panels.issue-list.refresh must be an object with interval_secs only or on_event only"
                .to_owned()
        )
    );
    assert_eq!(
        parse(&with(|v| panel(v)["refresh"] = json!({ "on_event": [] }))).unwrap_err(),
        (
            ManifestErrorKind::Panel,
            "panels.issue-list.refresh.on_event must be a list of 1 to 16 triggers".to_owned()
        )
    );
}

#[test]
fn the_name_combine_is_reserved() {
    assert_eq!(
        parse(&with(|v| v["name"] = json!("combine"))).unwrap_err(),
        (
            ManifestErrorKind::Plugin,
            "name combine is reserved for Combine's built-in panel types".to_owned()
        )
    );
}

fn long(n: usize) -> String {
    "x".repeat(n)
}

#[test]
fn each_refusal_has_its_kind_and_message() {
    use ManifestErrorKind::*;
    let params =
        |edit: &dyn Fn(&mut Value)| with(|v| edit(&mut v["panels"]["issue-list"]["params"]));
    let cases: Vec<(Value, ManifestErrorKind, String)> = vec![
        (with(|v| v["name"] = json!("SECRET-156")), Plugin,
            "name must be 1 to 32 bytes of a-z, 0-9 and -, starting with a letter".into()),
        (with(|v| v["release"] = json!("01.2.0")), Plugin,
            "release must be MAJOR.MINOR.PATCH, each a number of at most 9 digits without leading zeros".into()),
        (with(|v| v["description"] = json!("a\nb")), Plugin,
            "description must be a string of at most 1024 bytes with no control characters".into()),
        (with(|v| { v.as_object_mut().unwrap().remove("name"); }), Schema, "name is missing".into()),
        (with(|v| { v.as_object_mut().unwrap().remove("panels"); }), Panel,
            "a plugin declares at least one panel type or kind".into()),
        (with(|v| v["panels"] = json!([])), Schema, "panels must be an object".into()),
        (with(|v| v["name"] = json!(5)), Schema, "name must be a string".into()),
        (with(|v| v["SECRET-156"] = json!(1)), Schema,
            "plugin.json has a field that isn't part of the manifest".into()),
        (with(|v| v["version"] = json!(2)), Version, "plugin.json must be an object whose version is 1".into()),
        (with(|v| v["version"] = json!(1.0)), Version, "plugin.json must be an object whose version is 1".into()),
        (with(|v| v["capabilities"] = json!({ "net": [] })), Capabilities,
            "capabilities has a field other than cli or mcp".into()),
        (with(|v| v["capabilities"] = json!({ "cli": "gh" })), Capabilities,
            "capabilities.cli must be a list of strings".into()),
        (with(|v| v["capabilities"] = json!({ "cli": [1] })), Capabilities,
            "capabilities.cli must be a list of strings".into()),
        (with(|v| v["capabilities"] = json!({ "cli": (0..65).map(|i| format!("c{i}")).collect::<Vec<_>>() })),
            Capabilities, "capabilities.cli holds 65 labels; the limit is 64".into()),
        (with(|v| v["capabilities"] = json!({ "cli": ["gh", "-x"] })), Capabilities,
            "capabilities.cli[1] must be 1 to 64 bytes of a-z, 0-9 and -, starting with a letter or digit".into()),
        (with(|v| v["capabilities"] = json!({ "cli": ["gh", "x", "gh"] })), Capabilities,
            "capabilities.cli[2] repeats capabilities.cli[0]".into()),
        (with(|v| v["capabilities"]["mcp"] = Value::Null), Capabilities,
            "capabilities.mcp must be a list of strings".into()),
        (with(|v| v["capabilities"]["mcp"] = json!(["s/read", "s/read"])), Capabilities,
            "capabilities.mcp[1] repeats capabilities.mcp[0]".into()),
        (with(|v| v["panels"] = json!({})), Panel, "a plugin declares at least one panel type or kind".into()),
        (with(|v| v["panels"] = json!({ "Bad": {} })), Panel,
            "panels has a name that isn't 1 to 64 bytes of a-z, 0-9 and -, starting with a letter".into()),
        (with(|v| v["panels"]["issue-list"] = json!(1)), Panel, "panels.issue-list must be an object".into()),
        (with(|v| panel(v)["SECRET-156"] = json!(1)), Panel,
            "panels.issue-list has a field that isn't part of a panel type".into()),
        (with(|v| { panel(v).as_object_mut().unwrap().remove("loader"); }), Panel,
            "panels.issue-list.loader is missing".into()),
        (with(|v| panel(v)["title"] = json!("")), Panel,
            "panels.issue-list.title must be 1 to 256 bytes with no control characters".into()),
        (with(|v| panel(v)["produces"] = json!(3)), Panel, "panels.issue-list.produces must be a string".into()),
        (with(|v| panel(v)["min_minor"] = json!(-1)), Panel,
            "panels.issue-list.min_minor must be an integer of at least 0".into()),
        (with(|v| panel(v)["loader"] = json!("../x.js")), Panel,
            "panels.issue-list.loader must be a relative path of 1 to 512 bytes and at most 8 segments of 1 to 128 bytes of A-Z, a-z, 0-9, _, . and -, none starting with .".into()),
        (with(|v| panel(v)["refresh"] = json!({ "interval_secs": 120, "x": 1 })), Panel,
            "panels.issue-list.refresh must be an object with interval_secs only or on_event only".into()),
        (with(|v| panel(v)["refresh"] = json!({ "interval_secs": 9 })), Panel,
            "panels.issue-list.refresh.interval_secs must be from 10 to 86400".into()),
        (with(|v| panel(v)["refresh"] = json!({ "interval_secs": 86401 })), Panel,
            "panels.issue-list.refresh.interval_secs must be from 10 to 86400".into()),
        (with(|v| panel(v)["time_limit_secs"] = json!(9)), Panel,
            "panels.issue-list.time_limit_secs must be from 10 to 30".into()),
        (with(|v| panel(v)["time_limit_secs"] = json!(31)), Panel,
            "panels.issue-list.time_limit_secs must be from 10 to 30".into()),
        (with(|v| panel(v)["time_limit_secs"] = json!("20")), Panel,
            "panels.issue-list.time_limit_secs must be from 10 to 30".into()),
        (with(|v| panel(v)["params"] = json!([])), Params,
            "panels.issue-list.params must be an object with type \"object\", additionalProperties false and properties".into()),
        (params(&|p| p["additionalProperties"] = json!(true)), Params,
            "panels.issue-list.params must be an object with type \"object\", additionalProperties false and properties".into()),
        (params(&|p| p["$ref"] = json!("#/x")), Params,
            "panels.issue-list.params has a keyword outside the parameter subset".into()),
        (params(&|p| p["properties"] = json!((0..33).map(|i| (format!("p{i}"), json!({ "type": "string" }))).collect::<serde_json::Map<_, _>>())),
            Params, "panels.issue-list.params.properties holds 33 parameters; the limit is 32".into()),
        (params(&|p| p["properties"]["Bad"] = json!({ "type": "string" })), Params,
            "panels.issue-list.params.properties has a name that isn't 1 to 64 bytes of a-z, 0-9 and _, starting with a letter".into()),
        (params(&|p| p["required"] = json!(["nope"])), Params,
            "panels.issue-list.params.required must list distinct declared parameters".into()),
        (params(&|p| p["required"] = json!(["limit", "limit"])), Params,
            "panels.issue-list.params.required must list distinct declared parameters".into()),
        (params(&|p| p["title"] = json!("")), Params,
            "panels.issue-list.params.title must be 1 to 256 bytes with no control characters".into()),
        (params(&|p| p["description"] = json!(long(1025))), Params,
            "panels.issue-list.params.description must be a string of at most 1024 bytes with no control characters".into()),
    ];
    for (value, kind, detail) in cases {
        let (got_kind, got_detail) = parse(&value).unwrap_err();
        assert_eq!(
            (got_kind, got_detail.as_str()),
            (kind, detail.as_str()),
            "{value}"
        );
        assert!(!got_detail.contains("SECRET-156"), "{got_detail}");
    }

    let prefix = "panels.issue-list.params.properties.limit";
    let property: Vec<(Value, String)> = vec![
        (json!(1), format!("{prefix} must be an object")),
        (json!({ "type": "integer", "$ref": "x" }), format!("{prefix} has a keyword outside the parameter subset")),
        (json!({ "type": "array" }), format!("{prefix}.type must be string, integer, number or boolean")),
        (json!({ "type": "integer", "pattern": "a" }),
            format!("{prefix}: minLength, maxLength, pattern and format apply only to a string")),
        (json!({ "type": "string", "minimum": 1 }),
            format!("{prefix}: minimum and maximum apply only to an integer or a number")),
        (json!({ "type": "string", "minLength": 5, "maxLength": 2 }),
            format!("{prefix}.minLength and maxLength must be integers from 0 to 4096, minLength at most maxLength")),
        (json!({ "type": "string", "maxLength": 4097 }),
            format!("{prefix}.minLength and maxLength must be integers from 0 to 4096, minLength at most maxLength")),
        (json!({ "type": "integer", "minimum": 1.5 }),
            format!("{prefix}.minimum and maximum must be numbers (integers for an integer), minimum at most maximum")),
        (json!({ "type": "number", "minimum": 5, "maximum": 1 }),
            format!("{prefix}.minimum and maximum must be numbers (integers for an integer), minimum at most maximum")),
        (json!({ "type": "string", "pattern": "" }), format!("{prefix}.pattern must be 1 to 1024 bytes")),
        (json!({ "type": "string", "pattern": long(1025) }), format!("{prefix}.pattern must be 1 to 1024 bytes")),
        (json!({ "type": "string", "pattern": "(?=x)" }),
            format!("{prefix}.pattern isn't a regular expression the daemon's regex engine accepts")),
        (json!({ "type": "string", "format": "email" }), format!("{prefix}.format must be date-time or uri")),
        (json!({ "type": "string", "enum": [] }),
            format!("{prefix}.enum must hold 1 to 64 distinct strings, numbers or booleans")),
        (json!({ "type": "string", "enum": ["a", "a"] }),
            format!("{prefix}.enum must hold 1 to 64 distinct strings, numbers or booleans")),
        (json!({ "type": "string", "enum": [null] }),
            format!("{prefix}.enum must hold 1 to 64 distinct strings, numbers or booleans")),
        (json!({ "type": "string", "const": [1] }), format!("{prefix}.const must be a string, number or boolean")),
        (json!({ "type": "string", "default": null }), format!("{prefix}.default must be a string, number or boolean")),
        (json!({ "type": "string", "title": "" }),
            format!("{prefix}.title must be 1 to 256 bytes with no control characters")),
        (json!({ "type": "string", "description": "a\u{7}" }),
            format!("{prefix}.description must be a string of at most 1024 bytes with no control characters")),
        (json!({ "type": "string", "x-combine-setting": "combine.x" }),
            format!("{prefix}.x-combine-setting must be a space settings key outside the combine. namespace")),
    ];
    for (value, detail) in property {
        let edited = with(|v| *prop(v, "limit") = value.clone());
        let (kind, got) = parse(&edited).unwrap_err();
        assert_eq!((kind, got.as_str()), (Params, detail.as_str()), "{value}");
    }

    let raw = |text: &str| parse_plugin_manifest(text.as_bytes()).unwrap_err();
    let error = raw(&long(65_537));
    assert_eq!(error.kind, TooLarge);
    assert_eq!(
        error.detail,
        "plugin.json is 65537 bytes; the limit is 65536"
    );
    let error = raw("{\n  \"version\": }");
    assert_eq!(error.kind, Json);
    assert_eq!(
        error.detail,
        "plugin.json isn't valid JSON (line 2, column 14)"
    );
    let error = raw("{\"version\":1,\n\"name\":\"a\",\"name\":\"b\"}");
    assert_eq!(error.kind, DuplicateKey);
    assert!(
        error
            .detail
            .starts_with("plugin.json repeats a key in one object (line 2"),
        "{error}"
    );
    let deep = format!("{}1{}", "[".repeat(33), "]".repeat(33));
    let error = raw(&deep);
    assert_eq!(
        (error.kind, error.detail.as_str()),
        (Json, "plugin.json nests deeper than 32 levels")
    );
    assert_eq!(
        error.to_string(),
        "json: plugin.json nests deeper than 32 levels"
    );
    assert_eq!(raw("[]").kind, Version);
}

#[test]
fn the_first_failure_wins_across_rows() {
    let value = with(|v| {
        v["name"] = json!("Bad");
        v["panels"] = json!({});
    });
    assert_eq!(parse(&value).unwrap_err().0, ManifestErrorKind::Plugin);
    // Row 8 runs for every panel type before row 9a runs for any.
    let value = with(|v| {
        v["panels"]["a"] = json!({ "title": "", "produces": "x", "loader": "l.js" });
        v["panels"]["b"] = json!({ "title": "B" });
    });
    assert_eq!(parse(&value).unwrap_err().1, "panels.b.produces is missing");
}

#[test]
fn the_parameter_subset_is_exactly_the_proposals() {
    let all = json!({
        "s": { "type": "string", "title": "S", "description": "d", "enum": ["a", "b"], "const": "a",
            "default": "a", "minLength": 0, "maxLength": 4096, "pattern": "a+", "format": "date-time",
            "x-combine-setting": "jira.x" },
        "u": { "type": "string", "format": "uri" },
        "i": { "type": "integer", "minimum": -5, "maximum": 5, "enum": [1, 2] },
        "n": { "type": "number", "minimum": 0.5, "maximum": 1.5, "default": 1.0 },
        "b": { "type": "boolean", "default": true, "const": true }
    });
    let ok = with(|v| {
        v["panels"]["issue-list"]["params"]["properties"] = all.clone();
        v["panels"]["issue-list"]["params"]["required"] = json!(["s"]);
    });
    let manifest = parse(&ok).unwrap();
    assert_eq!(manifest.panels["issue-list"].params.properties.len(), 5);

    let refused: Vec<(&str, Value)> = vec![
        ("$ref", json!({ "$ref": "#/x" })),
        ("items", json!({ "type": "string", "items": {} })),
        ("minItems", json!({ "type": "string", "minItems": 1 })),
        ("maxItems", json!({ "type": "string", "maxItems": 1 })),
        ("oneOf", json!({ "type": "string", "oneOf": [] })),
        ("allOf", json!({ "type": "string", "allOf": [] })),
        ("not", json!({ "type": "string", "not": {} })),
        ("if", json!({ "type": "string", "if": {} })),
        (
            "patternProperties",
            json!({ "type": "string", "patternProperties": {} }),
        ),
        ("type array", json!({ "type": ["string", "null"] })),
        ("type object", json!({ "type": "object" })),
        ("type null", json!({ "type": "null" })),
        (
            "nested object",
            json!({ "type": "object", "properties": {} }),
        ),
        (
            "format email",
            json!({ "type": "string", "format": "email" }),
        ),
        ("lookahead", json!({ "type": "string", "pattern": "(?=x)" })),
        (
            "backreference",
            json!({ "type": "string", "pattern": "(a)\\1" }),
        ),
        (
            "combine setting",
            json!({ "type": "string", "x-combine-setting": "combine.x" }),
        ),
        (
            "malformed key",
            json!({ "type": "string", "x-combine-setting": "Jira.X" }),
        ),
    ];
    for (what, property) in refused {
        let edited = with(|v| *prop(v, "limit") = property.clone());
        let (kind, _) = parse(&edited).expect_err(what);
        assert_eq!(kind, ManifestErrorKind::Params, "{what}");
    }
    for (what, edit) in [
        (
            "additionalProperties true",
            json!({ "type": "object", "additionalProperties": true, "properties": {} }),
        ),
        (
            "additionalProperties missing",
            json!({ "type": "object", "properties": {} }),
        ),
        (
            "required undeclared",
            json!({ "type": "object", "additionalProperties": false, "properties": {}, "required": ["x"] }),
        ),
    ] {
        let edited = with(|v| panel(v)["params"] = edit.clone());
        assert_eq!(
            parse(&edited).expect_err(what).0,
            ManifestErrorKind::Params,
            "{what}"
        );
    }
    assert!(valid_param_name("a_b1") && !valid_param_name("1a") && !valid_param_name("A"));
}

#[test]
fn the_plugin_hash_is_sha256_of_the_file_list() {
    let loader: &[u8] = b"export default async () => [];";
    let manifest: &[u8] = br#"{"version":1}"#;
    let hex = |bytes: &[u8]| {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let files = [("plugin.json", manifest), ("panels/a/loader.js", loader)];
    let text = file_list_text(&files);
    assert_eq!(
        text,
        format!(
            "{}  panels/a/loader.js\n{}  plugin.json\n",
            hex(loader),
            hex(manifest)
        )
    );
    assert_eq!(plugin_hash(&files), hex(text.as_bytes()));
    assert_eq!(plugin_hash(&files).len(), 64);
    // The order given doesn't matter; the content does.
    let reversed = [files[1], files[0]];
    assert_eq!(plugin_hash(&reversed), plugin_hash(&files));
    let changed = [("plugin.json", manifest), ("panels/a/loader.js", &b"x"[..])];
    assert_ne!(plugin_hash(&changed), plugin_hash(&files));
    // A file's path is covered too.
    let renamed = [("plugin.json", manifest), ("panels/b/loader.js", loader)];
    assert_ne!(plugin_hash(&renamed), plugin_hash(&files));
}

#[test]
fn references_and_releases_follow_their_grammar() {
    for (text, major) in [("0.0.0", 0), ("1.2.3", 1), ("999999999.0.1", 999_999_999)] {
        let release = Release::parse(text).unwrap();
        assert_eq!(release.major, major);
        assert_eq!(release.to_string(), text);
    }
    for text in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "01.2.3",
        "1.02.3",
        "1.2.03",
        "1.2.-3",
        "1.2.x",
        "1..3",
        "9999999999.0.0",
        " 1.2.3",
        "1.2.3 ",
        "+1.2.3",
    ] {
        assert!(Release::parse(text).is_none(), "{text:?}");
    }
    let reference = PluginRef::parse("jira@1/issue-list").unwrap();
    assert_eq!(
        reference,
        PluginRef {
            plugin: "jira".into(),
            major: 1,
            panel_type: "issue-list".into()
        }
    );
    assert_eq!(reference.to_string(), "jira@1/issue-list");
    assert_eq!(PluginRef::parse("a@0/b").unwrap().major, 0);
    for text in [
        "",
        "jira",
        "jira@1",
        "jira@/x",
        "jira@1/",
        "@1/x",
        "Jira@1/x",
        "jira@01/x",
        "jira@1.2/x",
        "jira@1/X",
        "jira@1/x/y",
        "jira@-1/x",
        "-a@1/x",
        "jira@1/-x",
    ] {
        assert_eq!(
            PluginRef::parse(text).unwrap_err(),
            "plugin must be <plugin>@<major>/<panel type>",
            "{text:?}"
        );
    }
    assert!(valid_plugin_path("panels/a/loader.js") && valid_plugin_path("a"));
    for path in [
        "",
        "/a",
        "a/",
        "a//b",
        ".a",
        "a/.b",
        "../a",
        "a b",
        "a\\b",
        &"a/".repeat(9),
        &"x".repeat(129),
    ] {
        assert!(!valid_plugin_path(path), "{path:?}");
    }
    assert!(valid_plugin_path(&"a/".repeat(7).add("a")));
    assert!(valid_settings_key("jira.project") && valid_settings_key("a.0_b-c.d"));
    for key in [
        "jira",
        "combine.x",
        "Jira.x",
        "jira.",
        "jira._x",
        "jira.X",
        ".x",
    ] {
        assert!(!valid_settings_key(key), "{key:?}");
    }
    assert!(!valid_settings_key(&format!("jira.x{}", "y".repeat(95))));
    assert!(valid_settings_key(&format!("jira.{}", "y".repeat(95))));
}

trait Add {
    fn add(self, other: &str) -> String;
}

impl Add for String {
    fn add(mut self, other: &str) -> String {
        self.push_str(other);
        self
    }
}

#[test]
fn loader_files_are_checked_in_the_third_phase() {
    let manifest = parse(&base()).unwrap();
    let loader = "panels/issue-list/loader.js";
    assert_eq!(check_loader_files(&manifest, &[(loader, b"x")]), Ok(()));
    let error = check_loader_files(&manifest, &[("plugin.json", b"{}")]).unwrap_err();
    assert_eq!(error.kind, ManifestErrorKind::Files);
    assert_eq!(
        error.detail,
        "panels.issue-list.loader names no file of the plugin"
    );
    let error = check_loader_files(&manifest, &[(loader, &[0xff, 0xfe])]).unwrap_err();
    assert_eq!(error.detail, "panels.issue-list.loader isn't UTF-8 text");
}

#[test]
fn strict_parse_refuses_repeats_and_depth() {
    assert!(parse_strict(br#"{"a":[1,{"b":null}],"c":"d"}"#).is_ok());
    assert!(matches!(
        parse_strict(br#"{"a":{"b":1,"b":2}}"#),
        Err(StrictJsonError::DuplicateKey { line: 1, .. })
    ));
    assert!(matches!(
        parse_strict(b"{} x"),
        Err(StrictJsonError::Json { .. })
    ));
    let nest = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
    assert!(parse_strict(nest(32).as_bytes()).is_ok());
    assert_eq!(
        parse_strict(nest(33).as_bytes()),
        Err(StrictJsonError::TooDeep)
    );
}

fn kinds_plugin() -> Value {
    json!({
        "version": 1, "name": "acme", "release": "1.0.0", "kinds": ["list", "prs"],
        "panels": {
            "mine": { "title": "Mine", "kind": "acme@1/list", "loader": "l.js" },
            "both": { "title": "Both", "kind": "acme@1/list", "loader": "l.js",
                "reads": ["acme@1/prs", "jira@2/detail"] }
        }
    })
}

fn kinds_with(edit: impl FnOnce(&mut Value)) -> Value {
    let mut value = kinds_plugin();
    edit(&mut value);
    value
}

fn panel_of(value: &mut Value) -> &mut Value {
    &mut value["panels"]["mine"]
}

#[test]
fn a_plugin_declares_kinds_and_panel_types_that_fill_them() {
    let manifest = parse(&kinds_plugin()).unwrap();
    assert_eq!(manifest.kinds, ["list", "prs"]);
    let mine = &manifest.panels["mine"];
    assert_eq!(mine.produces, None);
    assert_eq!(mine.kind, KindRef::parse("acme@1/list"));
    assert_eq!(mine.reads, None);
    let both = &manifest.panels["both"];
    assert_eq!(
        both.reads,
        Some(vec![
            KindRef::parse("acme@1/prs").unwrap(),
            KindRef::parse("jira@2/detail").unwrap()
        ])
    );
    let only_kinds = kinds_with(|v| {
        v.as_object_mut().unwrap().remove("panels");
    });
    assert!(parse(&only_kinds).unwrap().panels.is_empty());
    let only_panels = with(|_| {});
    assert!(parse(&only_panels).unwrap().kinds.is_empty());
}

#[test]
fn each_kind_refusal_has_its_kind_and_message() {
    use ManifestErrorKind::*;
    let own = "acme@1/list";
    let cases: Vec<(Value, ManifestErrorKind, String)> = vec![
        (kinds_with(|v| v["kinds"] = json!({})), Schema, "kinds must be a list".into()),
        (kinds_with(|v| v["kinds"] = json!(["a", 1])), Kind, "kinds must be a list of kind names".into()),
        (kinds_with(|v| v["kinds"] = json!((0..17).map(|i| format!("k{i}")).collect::<Vec<_>>())), Kind,
            "kinds holds 17 kinds; the limit is 16".into()),
        (kinds_with(|v| v["kinds"] = json!(["list", "A"])), Kind,
            "kinds[1] must be 1 to 32 bytes of a-z, 0-9 and -, starting with a letter".into()),
        (kinds_with(|v| v["kinds"] = json!(["combine/x"])), Kind,
            "kinds[0] must be 1 to 32 bytes of a-z, 0-9 and -, starting with a letter".into()),
        (kinds_with(|v| v["kinds"] = json!(["list", "prs", "list"])), Kind, "kinds[2] repeats kinds[0]".into()),
        (kinds_with(|v| v["panels"] = json!((0..17).map(|i| (format!("t{i}"), json!({}))).collect::<serde_json::Map<_, _>>())),
            Panel, "panels holds 17 panel types; the limit is 16".into()),
        (kinds_with(|v| { v["kinds"] = json!([]); v["panels"] = json!({}); }), Panel,
            "a plugin declares at least one panel type or kind".into()),
        (kinds_with(|v| panel_of(v)["produces"] = json!("combine/issue@1")), Panel,
            "panels.mine.produces can't go with kind: a panel type that fills a kind takes its record type and paging from the kind".into()),
        (kinds_with(|v| panel_of(v)["min_minor"] = json!(0)), Panel,
            "panels.mine.min_minor can't go with kind: a panel type that fills a kind takes its record type and paging from the kind".into()),
        (kinds_with(|v| panel_of(v)["paging"] = json!({})), Panel,
            "panels.mine.paging can't go with kind: a panel type that fills a kind takes its record type and paging from the kind".into()),
        (kinds_with(|v| panel_of(v)["columns"] = json!([])), Panel,
            "panels.mine.columns can't go with kind: a panel type that fills a kind takes its record type and paging from the kind".into()),
        (kinds_with(|v| panel_of(v)["x_axis"] = json!("time")), Panel,
            "panels.mine.x_axis can't go with kind: a panel type that fills a kind takes its record type and paging from the kind".into()),
        (with(|v| panel(v)["reads"] = json!([own])), Panel, "panels.issue-list.reads goes only with kind".into()),
        (with(|v| { panel(v).as_object_mut().unwrap().remove("produces"); }), Panel,
            "panels.issue-list.produces is missing".into()),
        (kinds_with(|v| panel_of(v)["kind"] = json!("combine/x")), Panel,
            "panels.mine.kind must be a kind reference: <plugin>@<major>/<kind>".into()),
        (kinds_with(|v| panel_of(v)["kind"] = json!("acme@01/list")), Panel,
            "panels.mine.kind must be a kind reference: <plugin>@<major>/<kind>".into()),
        (kinds_with(|v| panel_of(v)["kind"] = json!(3)), Panel,
            "panels.mine.kind must be a kind reference: <plugin>@<major>/<kind>".into()),
        (kinds_with(|v| panel_of(v)["kind"] = json!("acme@1/other")), Panel,
            "panels.mine.kind names acme@1/other, which this plugin's kinds don't declare".into()),
        (kinds_with(|v| panel_of(v)["reads"] = json!([])), Panel,
            "panels.mine.reads must be a list of 1 to 4 kind references".into()),
        (kinds_with(|v| panel_of(v)["reads"] = json!(["a@1/a", "a@1/b", "a@1/c", "a@1/d", "a@1/e"])), Panel,
            "panels.mine.reads must be a list of 1 to 4 kind references".into()),
        (kinds_with(|v| panel_of(v)["reads"] = json!("acme@1/prs")), Panel,
            "panels.mine.reads must be a list of 1 to 4 kind references".into()),
        (kinds_with(|v| panel_of(v)["reads"] = json!(["acme@1/prs", "x"])), Panel,
            "panels.mine.reads[1] must be a kind reference: <plugin>@<major>/<kind>".into()),
        (kinds_with(|v| panel_of(v)["reads"] = json!(["jira@2/d", "jira@2/d"])), Panel,
            "panels.mine.reads[1] repeats reads[0]".into()),
        (kinds_with(|v| panel_of(v)["reads"] = json!(["acme@1/nope"])), Panel,
            "panels.mine.reads[0] names acme@1/nope, which this plugin's kinds don't declare".into()),
    ];
    for (value, kind, detail) in cases {
        assert_eq!(parse(&value), Err((kind, detail)), "{value}");
    }
}

#[test]
fn a_reference_to_another_major_or_plugin_isnt_own() {
    let value = kinds_with(|v| {
        panel_of(v)["kind"] = json!("acme@2/other");
        panel_of(v)["reads"] = json!(["acme@2/nope", "other@1/list"]);
    });
    assert!(parse(&value).is_ok());
}

#[test]
fn reads_and_on_event_refuse_together() {
    let value = kinds_with(|v| {
        panel_of(v)["reads"] = json!(["jira@2/detail"]);
        panel_of(v)["refresh"] = json!({ "on_event": [{ "topic": "terminal.*" }] });
    });
    assert_eq!(
        parse(&value),
        Err((
            ManifestErrorKind::Panel,
            "panels.mine: a panel type can't both follow selection keys and refresh on events in M4"
                .to_owned()
        ))
    );
}

#[test]
fn a_kinds_file_is_checked_in_the_third_phase() {
    let manifest = parse(&kinds_plugin()).unwrap();
    let files: &[(&str, &[u8])] = &[("l.js", b"x"), ("kinds/list.json", b"{}")];
    let error = check_loader_files(&manifest, files).unwrap_err();
    assert_eq!(error.kind, ManifestErrorKind::Files);
    assert_eq!(
        error.detail,
        "kinds[1] names no file of the plugin (kinds/prs.json)"
    );
    let all: &[(&str, &[u8])] = &[
        ("l.js", b"x"),
        ("kinds/list.json", b"{}"),
        ("kinds/prs.json", b"{}"),
    ];
    assert_eq!(check_loader_files(&manifest, all), Ok(()));
}

#[test]
fn a_panel_type_that_fills_a_kind_skips_the_produces_checks() {
    let manifest = parse(&kinds_plugin()).unwrap();
    assert_eq!(check_plugin(&manifest), Ok(()));
}

/// A plugin with the panel type `board`, which draws the page in `pages/board`, and `list`.
fn page_plugin(edit: impl FnOnce(&mut Value)) -> Value {
    let mut value = json!({
        "version": 1, "name": "acme", "release": "1.0.0",
        "panels": {
            "board": {
                "title": "Board", "page": "pages/board", "loader": "l.js",
                "refresh": { "interval_secs": 60 },
                "selects": ["day"], "follows": ["selected_issue", "selected_pr"],
                "loads_for": ["selected_pr"], "without_pages": "list" },
            "list": { "title": "List", "produces": "combine/log@1", "loader": "l.js" } }
    });
    edit(&mut value);
    value
}

#[test]
fn a_panel_type_draws_its_own_page() {
    let manifest = parse(&page_plugin(|_| {})).unwrap();
    let board = &manifest.panels["board"];
    assert!(board.produces.is_none() && board.kind.is_none() && board.reads.is_none());
    let page = board.page.as_ref().unwrap();
    assert_eq!(page.folder, "pages/board");
    assert_eq!(page.selects, ["day"]);
    assert_eq!(page.follows, ["selected_issue", "selected_pr"]);
    assert_eq!(page.loads_for, ["selected_pr"]);
    assert_eq!(page.without_pages.as_deref(), Some("list"));
    assert!(manifest.panels["list"].page.is_none());
    assert_eq!(check_plugin(&manifest), Ok(()));

    for (path, held) in [
        ("pages/board/index.html", true),
        ("pages/board/js/app.js", true),
        ("pages/board", false),
        ("pages/boards/index.html", false),
        ("l.js", false),
    ] {
        assert_eq!(manifest.is_page_file(path), held, "{path}");
    }

    // All but the folder may be left out, and two types may share it.
    let shared = page_plugin(|v| {
        v["panels"]["board"] = json!({ "title": "Board", "page": "pages/board", "loader": "l.js" });
        v["panels"]["other"] = v["panels"]["board"].clone();
    });
    let manifest = parse(&shared).unwrap();
    let page = manifest.panels["other"].page.as_ref().unwrap();
    assert!(page.selects.is_empty() && page.follows.is_empty() && page.loads_for.is_empty());
}

#[test]
fn a_page_needs_its_index_html() {
    let manifest = parse(&page_plugin(|_| {})).unwrap();
    let files = |page: &'static str| -> Vec<(&'static str, &'static [u8])> {
        vec![("l.js", &b"export default 1;"[..]), (page, &[0xff][..])]
    };
    assert_eq!(
        check_loader_files(&manifest, &files("pages/board/index.html")),
        Ok(())
    );
    let refused = check_loader_files(&manifest, &files("pages/board/board.html")).unwrap_err();
    assert_eq!(refused.kind, ManifestErrorKind::Files);
    assert_eq!(
        refused.detail,
        "panels.board.page has no index.html (pages/board/index.html)"
    );
}

#[test]
fn a_pages_files_have_limits_of_their_own() {
    let manifest = parse(&page_plugin(|_| {})).unwrap();
    let check = |files: &[(&str, usize)]| {
        check_file_budgets(&manifest, files.iter().copied()).map_err(|error| error.detail)
    };
    let (page, other) = (1_048_576, 204_800);
    let full = [
        ("a.js", other),
        ("b.js", other),
        ("c.js", other),
        ("d.js", other),
        ("e.js", other),
        ("f.js", 24_576),
        ("pages/board/1.png", page),
        ("pages/board/2.png", page),
        ("pages/board/3.png", page),
    ];
    assert_eq!(check(&full), Ok(()));
    for (path, size, refusal) in [
        (
            "pages/board/4.png",
            1,
            "the files of the plugin's pages are 3145729 bytes; the limit is 3145728",
        ),
        (
            "g.js",
            1,
            "the plugin's files are 1048577 bytes; the limit is 1048576",
        ),
        (
            "g.js",
            other + 1,
            "g.js is 204801 bytes; a plugin file is at most 204800",
        ),
        (
            "pages/board/4.png",
            page + 1,
            "pages/board/4.png is 1048577 bytes; a page's file is at most 1048576",
        ),
    ] {
        let mut files = full.to_vec();
        files.push((path, size));
        assert_eq!(check(&files), Err(refusal.to_owned()));
    }
}

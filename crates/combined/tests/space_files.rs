//! The space settings and the plugin lockfile: their strict parses and reasons.

use combined::model::{
    encode_space_settings, parse_plugin_lock, parse_space_settings, Release, SpaceFile,
    SpaceSettings,
};
use serde_json::json;

fn settings(text: &str) -> Result<combined::model::SpaceSettings, String> {
    parse_space_settings(text.as_bytes())
}

#[test]
fn space_settings_parse() {
    let parsed = settings(r#"{"version":1,"settings":{"jira.project":"PROJ","gh.limit":5,"x.on":true,"x.ratio":1.5}}"#).unwrap();
    assert_eq!(parsed.values.len(), 4);
    assert_eq!(parsed.values["jira.project"], json!("PROJ"));
    assert_eq!(parsed.values["gh.limit"], json!(5));
    assert_eq!(parsed.values["x.on"], json!(true));
    assert_eq!(parsed.values["x.ratio"], json!(1.5));
    assert!(settings(r#"{"version":1}"#).unwrap().values.is_empty());
    assert!(settings(r#"{"version":1,"settings":{}}"#)
        .unwrap()
        .values
        .is_empty());
    let at_limit = format!("jira.x{}", "y".repeat(10));
    assert!(settings(&format!(
        r#"{{"version":1,"settings":{{"{at_limit}":"{}"}}}}"#,
        "a".repeat(4096)
    ))
    .is_ok());
}

#[test]
fn each_unusable_settings_file_has_its_reason() {
    let big = format!(
        r#"{{"version":1,"settings":{{"a.b":"{}"}}}}"#,
        "x".repeat(16_384)
    );
    let many = format!(
        r#"{{"version":1,"settings":{{{}}}}}"#,
        (0..257)
            .map(|i| format!(r#""a.k{i}":1"#))
            .collect::<Vec<_>>()
            .join(",")
    );
    let cases: Vec<(String, String)> = vec![
        (
            big,
            "settings.json is 16419 bytes; the limit is 16384".into(),
        ),
        (
            "{\"version\":1,\n\"settings\":{,}}".into(),
            "settings.json isn't valid JSON (line 2, column 13)".into(),
        ),
        (
            "{\"version\":1,\"settings\":{\"a.b\":1,\n\"a.b\":2}}".into(),
            "settings.json repeats a key in one object (line 2, column 5)".into(),
        ),
        (
            r#"{"version":2}"#.into(),
            "settings.json must be an object whose version is 1".into(),
        ),
        (
            r#"[]"#.into(),
            "settings.json must be an object whose version is 1".into(),
        ),
        (
            r#"{"version":1,"extra":1}"#.into(),
            "settings.json has a top-level field other than version, settings and app_urls".into(),
        ),
        (
            r#"{"version":1,"settings":[]}"#.into(),
            "settings must be an object".into(),
        ),
        (many, "settings holds 257 keys; the limit is 256".into()),
        (
            r#"{"version":1,"settings":{"a.b":1,"nodot":1}}"#.into(),
            "settings key 2 isn't <namespace>.<name> in lower case, at most 128 bytes".into(),
        ),
        (
            r#"{"version":1,"settings":{"A.b":1}}"#.into(),
            "settings key 1 isn't <namespace>.<name> in lower case, at most 128 bytes".into(),
        ),
        (
            r#"{"version":1,"settings":{"combine.x":1}}"#.into(),
            "settings key 1 is in the reserved combine. namespace".into(),
        ),
        (
            r#"{"version":1,"settings":{"a.b":null}}"#.into(),
            "settings.a.b must be a string, number or boolean".into(),
        ),
        (
            r#"{"version":1,"settings":{"a.b":[1]}}"#.into(),
            "settings.a.b must be a string, number or boolean".into(),
        ),
        (
            format!(
                r#"{{"version":1,"settings":{{"a.b":"{}"}}}}"#,
                "x".repeat(4097)
            ),
            "settings.a.b is a string over 4096 bytes".into(),
        ),
    ];
    for (text, reason) in cases {
        assert_eq!(
            settings(&text).unwrap_err(),
            reason,
            "{}",
            &text[..text.len().min(80)]
        );
    }
}

#[test]
fn unknown_keys_are_kept_and_ignored() {
    let parsed = settings(r#"{"version":1,"settings":{"nobody.binds-this":"v"}}"#).unwrap();
    assert_eq!(parsed.values["nobody.binds-this"], json!("v"));
}

fn lock(text: &str) -> Result<combined::model::PluginLock, String> {
    parse_plugin_lock(text.as_bytes())
}

#[test]
fn the_lockfile_parses_and_refuses() {
    let hash = "a".repeat(64);
    let parsed = lock(&format!(
        r#"{{"version":1,"plugins":{{"jira":{{"release":"1.2.0","hash":"{hash}"}}}}}}"#
    ))
    .unwrap();
    assert_eq!(
        parsed.entries["jira"].release,
        Release {
            major: 1,
            minor: 2,
            patch: 0
        }
    );
    assert_eq!(parsed.entries["jira"].hash, hash);
    assert!(lock(r#"{"version":1}"#).unwrap().entries.is_empty());

    let entry = |body: &str| format!(r#"{{"version":1,"plugins":{{"jira":{body}}}}}"#);
    let shape = "plugins.jira must be { release, hash } with a release MAJOR.MINOR.PATCH and a 64 hex digit hash";
    for body in [
        "1".to_owned(),
        r#"{"release":"1.2.0"}"#.to_owned(),
        format!(r#"{{"release":"1.2","hash":"{hash}"}}"#),
        format!(r#"{{"release":"1.2.0","hash":"{}"}}"#, "A".repeat(64)),
        format!(r#"{{"release":"1.2.0","hash":"{}"}}"#, "a".repeat(63)),
        format!(r#"{{"release":"1.2.0","hash":"{hash}","x":1}}"#),
    ] {
        assert_eq!(lock(&entry(&body)).unwrap_err(), shape, "{body}");
    }
    let many = format!(
        r#"{{"version":1,"plugins":{{{}}}}}"#,
        (0..65)
            .map(|i| format!(r#""p{i}":{{"release":"1.0.0","hash":"{hash}"}}"#))
            .collect::<Vec<_>>()
            .join(",")
    );
    let cases: Vec<(String, String)> = vec![
        (
            "x".repeat(65_537),
            "plugins.lock.json is 65537 bytes; the limit is 65536".into(),
        ),
        (
            "{".into(),
            "plugins.lock.json isn't valid JSON (line 1, column 1)".into(),
        ),
        (
            r#"{"version":1,"plugins":{"a":{},"a":{}}}"#.into(),
            "plugins.lock.json repeats a key in one object (line 1, column 36)".into(),
        ),
        (
            r#"{"version":3}"#.into(),
            "plugins.lock.json must be an object whose version is 1".into(),
        ),
        (
            r#"{"version":1,"settings":{}}"#.into(),
            "plugins.lock.json has a top-level field other than version and plugins".into(),
        ),
        (
            r#"{"version":1,"plugins":[]}"#.into(),
            "plugins must be an object".into(),
        ),
        (many, "plugins holds 65 entries; the limit is 64".into()),
        (
            format!(
                r#"{{"version":1,"plugins":{{"Jira":{{"release":"1.0.0","hash":"{hash}"}}}}}}"#
            ),
            "plugins has a name that isn't 1 to 32 bytes of a-z, 0-9 and -, starting with a letter"
                .into(),
        ),
    ];
    for (text, reason) in cases {
        let got = lock(&text).unwrap_err();
        // The column of a JSON error is the parser's; only its prefix is pinned.
        let cut = reason.find("(line").unwrap_or(reason.len());
        assert!(got.starts_with(&reason[..cut]), "{got} vs {reason}");
    }
}

#[test]
fn space_files_name_their_paths_and_limits() {
    assert_eq!(SpaceFile::Settings.path(), "settings.json");
    assert_eq!(SpaceFile::Lock.path(), "plugins.lock.json");
    assert_eq!(SpaceFile::Settings.max_bytes(), 16_384);
    assert_eq!(SpaceFile::Lock.max_bytes(), 65_536);
}

#[test]
fn encoded_settings_parse_back_equal() {
    let empty = SpaceSettings::default();
    assert_eq!(
        encode_space_settings(&empty),
        "{\n  \"version\": 1,\n  \"settings\": {}\n}\n"
    );
    assert_eq!(
        parse_space_settings(encode_space_settings(&empty).as_bytes()),
        Ok(empty)
    );

    let mut settings = SpaceSettings::default();
    for (key, value) in [
        ("z.last", json!("tail")),
        ("jira.project", json!("PROJ \"quoted\" \u{e9}")),
        ("gh.limit", json!(5)),
        ("x.ratio", json!(1.5)),
        ("x.on", json!(false)),
        ("unbound.key", json!("kept")),
    ] {
        settings.values.insert(key.to_owned(), value);
    }
    let text = encode_space_settings(&settings);
    assert!(text.ends_with("}\n"));
    let order: Vec<_> = [
        "gh.limit",
        "jira.project",
        "unbound.key",
        "x.on",
        "x.ratio",
        "z.last",
    ]
    .iter()
    .map(|key| text.find(&format!("\"{key}\"")).unwrap())
    .collect();
    assert!(
        order.windows(2).all(|w| w[0] < w[1]),
        "keys are in byte order"
    );
    assert!(text.starts_with("{\n  \"version\": 1,\n  \"settings\": {\n    \"gh.limit\": 5,"));
    assert_eq!(parse_space_settings(text.as_bytes()), Ok(settings.clone()));
    assert_eq!(encode_space_settings(&settings), text);
}

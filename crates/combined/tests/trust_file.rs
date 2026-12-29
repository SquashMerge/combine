//! trust.json: its parse, its one encoding, and the caps on installs and approvals.

use std::collections::BTreeMap;

use combined::model::{
    parse_trust_file, ManifestApproval, Origin, PluginInstall, PopupApproval, Release, Scope,
    TrustFile, TrustFileErrorKind, ValueApproval, APPROVALS_PER_ORIGIN_MAX, INSTALLS_MAX,
    POPUP_APPROVALS_MAX, TRUST_MAX_BYTES, VALUE_APPROVALS_MAX,
};
use serde_json::json;

fn hash(n: u64) -> String {
    format!("{n:064x}")
}

fn install(scope: Scope, name: &str, minor: u32, n: u64) -> PluginInstall {
    PluginInstall {
        scope,
        name: name.to_owned(),
        release: Release {
            major: 1,
            minor,
            patch: 0,
        },
        hash: hash(n),
        at_ms: n,
    }
}

fn approval(n: u64, origin: Origin, at_ms: u64) -> ManifestApproval {
    ManifestApproval {
        hash: hash(n),
        space: "/work/p".to_owned(),
        panel: "issues".to_owned(),
        origin,
        at_ms,
        settings: BTreeMap::new(),
    }
}

/// A file holding `records`, built through the parse so that a test needn't add them one by one.
fn file_of(records: &[ManifestApproval]) -> TrustFile {
    let manifests: Vec<_> = records
        .iter()
        .map(|record| {
            json!({ "hash": record.hash, "space": record.space, "panel": record.panel,
                "origin": record.origin.as_str(), "at_ms": record.at_ms, "settings": record.settings })
        })
        .collect();
    let text = json!({ "version": 1, "manifests": manifests }).to_string();
    parse_trust_file(text.as_bytes()).unwrap()
}

#[test]
fn round_trip_and_sorting() {
    let mut settings = BTreeMap::new();
    settings.insert("jira.project".to_owned(), json!("PROJ"));
    let first = ManifestApproval {
        settings,
        ..approval(2, Origin::User, 20)
    };
    let file = TrustFile::empty()
        .with_install(install(Scope::Project("/b".into()), "zed", 0, 1))
        .unwrap()
        .with_install(install(Scope::Project("/a".into()), "zed", 0, 2))
        .unwrap()
        .with_install(install(Scope::Host, "zed", 3, 3))
        .unwrap()
        .with_install(install(Scope::Host, "jira", 2, 4))
        .unwrap()
        .with_approval(approval(9, Origin::Agent, 10))
        .with_approval(first);
    let order: Vec<(&str, &str)> = file
        .plugins()
        .iter()
        .map(|install| (install.scope.as_str(), install.name.as_str()))
        .collect();
    assert_eq!(
        order,
        [
            ("host", "jira"),
            ("host", "zed"),
            ("project", "zed"),
            ("project", "zed")
        ]
    );
    assert_eq!(file.plugins()[2].scope, Scope::Project("/a".into()));
    assert_eq!(file.manifests()[0].hash, hash(2));

    let text = file.encode();
    assert!(text.ends_with("}\n") && !text.ends_with("\n\n"));
    assert!(text.starts_with("{\n  \"version\": 1,\n  \"plugins\": [\n    {\n      \"scope\": \"host\",\n      \"name\": \"jira\",\n      \"release\": \"1.2.0\","));
    let project = text.find("\"project\": \"/a\"").unwrap();
    assert!(text[..project].ends_with("\"scope\": \"project\",\n      "));
    assert!(text[project..].starts_with("\"project\": \"/a\",\n      \"name\": \"zed\""));
    assert!(text.contains("\"origin\": \"user\",\n      \"at_ms\": 20,\n      \"settings\": {\n        \"jira.project\": \"PROJ\"\n      }"));
    assert!(text.contains("\"settings\": {}"));
    assert_eq!(parse_trust_file(text.as_bytes()).unwrap(), file);
    assert_eq!(parse_trust_file(text.as_bytes()).unwrap().encode(), text);

    assert_eq!(
        TrustFile::empty().encode(),
        "{\n  \"version\": 1,\n  \"plugins\": [],\n  \"manifests\": []\n}\n"
    );
    let defaults = parse_trust_file(br#"{"version":1}"#).unwrap();
    assert_eq!(defaults, TrustFile::empty());
}

#[test]
fn an_install_replaces_the_same_scope_and_name() {
    let file = TrustFile::empty()
        .with_install(install(Scope::Host, "jira", 1, 1))
        .unwrap()
        .with_install(install(Scope::Project("/p".into()), "jira", 1, 2))
        .unwrap();
    let replaced = file
        .with_install(install(Scope::Host, "jira", 5, 3))
        .unwrap();
    assert_eq!(replaced.plugins().len(), 2);
    assert_eq!(replaced.plugins()[0].release.minor, 5);
    assert_eq!(replaced.plugins()[1].release.minor, 1);

    let mut full = TrustFile::empty();
    for i in 0..INSTALLS_MAX {
        full = full
            .with_install(install(Scope::Host, &format!("p{i}"), 0, i as u64))
            .unwrap();
    }
    let error = full
        .with_install(install(Scope::Host, "extra", 0, 99))
        .unwrap_err();
    assert_eq!(error.kind, TrustFileErrorKind::Install);
    assert_eq!(
        error.detail,
        "trust.json holds 64 plugin installs; the limit is 64"
    );
    assert!(full.with_install(install(Scope::Host, "p3", 7, 99)).is_ok());
}

#[test]
fn the_oldest_approval_goes_first_past_4096() {
    let records: Vec<_> = (0..APPROVALS_PER_ORIGIN_MAX as u64)
        .map(|i| approval(i, Origin::User, 1_000 + i))
        .collect();
    let file = file_of(&records);
    assert_eq!(file.manifests().len(), 4096);
    let file = file.with_approval(approval(5_000, Origin::User, 9_000));
    assert_eq!(file.manifests().len(), 4096);
    assert!(file.approval(&hash(0)).is_none());
    assert!(file.approval(&hash(1)).is_some());
    assert!(file.approval(&hash(5_000)).is_some());
    let again = file.with_approval(approval(5_000, Origin::Agent, 1));
    assert_eq!(again, file);
    // The new one stays although the clock ran behind.
    let file = file.with_approval(approval(5_001, Origin::User, 1));
    assert_eq!(file.manifests().len(), 4096);
    assert!(file.approval(&hash(1)).is_none());
    assert!(file.approval(&hash(5_001)).is_some());
}

/// With a clock set back, those just approved are the oldest.
#[test]
fn approvals_given_together_stay_together_or_none_is_added() {
    let records: Vec<_> = (0..APPROVALS_PER_ORIGIN_MAX as u64)
        .map(|i| approval(i, Origin::User, 1_000 + i))
        .collect();
    let file = file_of(&records);
    // One of them is in the file already, and is the oldest there.
    let batch = |count: u64| -> Vec<_> {
        let new = (1..count).map(|i| approval(5_000 + i, Origin::User, 1));
        [approval(0, Origin::User, 1)]
            .into_iter()
            .chain(new)
            .collect()
    };
    let next = file.with_approvals(batch(3)).unwrap();
    assert_eq!(next.manifests().len(), 4096);
    for n in [0, 5_001, 5_002, 3] {
        assert!(next.approval(&hash(n)).is_some(), "{n}");
    }
    for n in [1, 2] {
        assert!(next.approval(&hash(n)).is_none(), "{n}");
    }
    assert_eq!(file.with_approvals(batch(1)), Some(file.clone()));

    // As many as fit, and one more. Nothing has to go for them, which would take long.
    let empty = TrustFile::empty();
    let most = empty.with_approvals(batch(4096)).unwrap();
    assert_eq!(most.manifests().len(), 4096);
    assert_eq!(empty.with_approvals(batch(4097)), None);

    // By size too: each is more than 1 MiB, and the file takes 8.
    let fat = |n: u64, origin| ManifestApproval {
        settings: (0..260)
            .map(|i| (format!("a.k{i}"), json!("v".repeat(4_076))))
            .collect(),
        ..approval(n, origin, 1)
    };
    let users = |n: std::ops::Range<u64>| n.map(|n| fat(n, Origin::User)).collect::<Vec<_>>();
    let held = TrustFile::empty().with_approvals(users(0..7)).unwrap();
    let next = held.with_approvals(users(10..14)).unwrap();
    assert!((10..14).all(|n| next.approval(&hash(n)).is_some()));
    assert_eq!(next.manifests().len(), 7);
    assert_eq!(held.with_approvals(users(10..18)), None);
    // An agent's still gives way to what the user approved.
    let agents = vec![fat(20, Origin::Agent), fat(21, Origin::Agent)];
    assert_eq!(held.with_approvals(agents), Some(held));
}

#[test]
fn agent_approvals_never_evict_user_approvals() {
    let mut records: Vec<_> = (0..100u64)
        .map(|i| approval(i, Origin::User, 10 + i))
        .collect();
    records.extend(
        (0..APPROVALS_PER_ORIGIN_MAX as u64)
            .map(|i| approval(10_000 + i, Origin::Agent, 5_000 + i)),
    );
    let file = file_of(&records).with_approval(approval(20_000, Origin::Agent, 9_000));
    let users = file
        .manifests()
        .iter()
        .filter(|r| r.origin == Origin::User)
        .count();
    let agents = file
        .manifests()
        .iter()
        .filter(|r| r.origin == Origin::Agent)
        .count();
    assert_eq!((users, agents), (100, 4096));
    assert!(file.approval(&hash(10_000)).is_none());

    // Past 8 MiB of encoding, agent records go before user records, each oldest first.
    let mut settings = BTreeMap::new();
    for i in 0..32 {
        settings.insert(format!("a.k{i}"), json!("v".repeat(4_000)));
    }
    let fat = |n: u64, origin, at_ms| ManifestApproval {
        settings: settings.clone(),
        ..approval(n, origin, at_ms)
    };
    let mut records: Vec<_> = (0..30u64).map(|i| fat(i, Origin::User, 10 + i)).collect();
    records.extend((0..30u64).map(|i| fat(100 + i, Origin::Agent, 1_000 + i)));
    let big = file_of(&records);
    assert!(big.encode().len() <= 8 * 1024 * 1024);
    let newest = fat(200, Origin::Agent, 9_999);
    let mut grown = big.clone();
    for i in 0..8u64 {
        grown = grown.with_approval(fat(300 + i, Origin::Agent, 2_000 + i));
    }
    grown = grown.with_approval(newest);
    assert!(grown.encode().len() <= 8 * 1024 * 1024);
    let kept_users = grown
        .manifests()
        .iter()
        .filter(|r| r.origin == Origin::User)
        .count();
    assert_eq!(kept_users, 30);
    assert!(grown.approval(&hash(100)).is_none());
    assert!(grown.approval(&hash(200)).is_some());
}

#[test]
fn duplicate_keys_refuse_the_file() {
    let error = parse_trust_file(b"{\"version\":1,\n\"plugins\":[],\"plugins\":[]}").unwrap_err();
    assert_eq!(error.kind, TrustFileErrorKind::DuplicateKey);
    assert!(
        error
            .detail
            .starts_with("trust.json repeats a key in one object (line 2"),
        "{error}"
    );
    let nested = format!(
        r#"{{"version":1,"manifests":[{{"hash":"{}","hash":"{}","space":"/a","panel":"p","origin":"user","at_ms":1}}]}}"#,
        hash(1),
        hash(1)
    );
    assert_eq!(
        parse_trust_file(nested.as_bytes()).unwrap_err().kind,
        TrustFileErrorKind::DuplicateKey
    );
}

#[test]
fn each_refusal_has_its_kind() {
    let h = hash(1);
    let install = |body: &str| format!(r#"{{"version":1,"plugins":[{body}]}}"#);
    let approval = |body: &str| format!(r#"{{"version":1,"manifests":[{body}]}}"#);
    let good_install =
        format!(r#"{{"scope":"host","name":"a","release":"1.0.0","hash":"{h}","at_ms":1}}"#);
    let good_approval =
        format!(r#"{{"hash":"{h}","space":"/s","panel":"p","origin":"user","at_ms":1}}"#);
    assert!(parse_trust_file(install(&good_install).as_bytes()).is_ok());
    assert!(parse_trust_file(approval(&good_approval).as_bytes()).is_ok());
    let cases: Vec<(String, TrustFileErrorKind, &str)> = vec![
        (
            "x".repeat(8_388_609),
            TrustFileErrorKind::TooLarge,
            "trust.json is 8388609 bytes; the limit is 8388608",
        ),
        (
            "{".into(),
            TrustFileErrorKind::Json,
            "trust.json isn't valid JSON (line 1, column 1)",
        ),
        (
            r#"{"version":2}"#.into(),
            TrustFileErrorKind::Version,
            "trust.json must be an object whose version is 1",
        ),
        (
            r#"{"version":1,"x":1}"#.into(),
            TrustFileErrorKind::Schema,
            "trust.json has a field that isn't part of the file",
        ),
        (
            r#"{"version":1,"plugins":{}}"#.into(),
            TrustFileErrorKind::Schema,
            "plugins must be a list",
        ),
        (
            install(&format!(
                r#"{{"scope":"project","name":"a","release":"1.0.0","hash":"{h}","at_ms":1}}"#
            )),
            TrustFileErrorKind::Install,
            "plugins[0].project is present exactly when scope is project",
        ),
        (
            install(&format!(
                r#"{{"scope":"host","project":"/p","name":"a","release":"1.0.0","hash":"{h}","at_ms":1}}"#
            )),
            TrustFileErrorKind::Install,
            "plugins[0].project is present exactly when scope is project",
        ),
        (
            install(&format!(
                r#"{{"scope":"project","project":"rel","name":"a","release":"1.0.0","hash":"{h}","at_ms":1}}"#
            )),
            TrustFileErrorKind::Install,
            "plugins[0].project must be an absolute path of at most 4096 bytes with no NUL",
        ),
        (
            install(&format!(
                r#"{{"scope":"host","name":"a","release":"1.0.0","hash":"{}","at_ms":1}}"#,
                "A".repeat(64)
            )),
            TrustFileErrorKind::Install,
            "plugins[0].hash must be 64 lowercase hex digits",
        ),
        (
            install(&format!("{good_install},{good_install}")),
            TrustFileErrorKind::Install,
            "plugins[1] repeats plugins[0]",
        ),
        (
            approval(&format!("{good_approval},{good_approval}")),
            TrustFileErrorKind::Approval,
            "manifests[1] repeats manifests[0]",
        ),
        (
            approval(&format!(
                r#"{{"hash":"{h}","space":"/s","panel":"p","origin":"root","at_ms":1}}"#
            )),
            TrustFileErrorKind::Approval,
            "manifests[0].origin must be user or agent",
        ),
        (
            approval(&format!(
                r#"{{"hash":"{h}","space":"s","panel":"p","origin":"user","at_ms":1}}"#
            )),
            TrustFileErrorKind::Approval,
            "manifests[0].space must be an absolute path",
        ),
        (
            approval(&format!(
                r#"{{"hash":"{h}","space":"/s","panel":"p","origin":"user","at_ms":1,"settings":{{"a.b":null}}}}"#
            )),
            TrustFileErrorKind::Approval,
            "manifests[0].settings has a value that isn't a string, number or boolean",
        ),
        (
            approval(&format!(
                r#"{{"hash":"{h}","space":"/s","panel":"p","origin":"user","at_ms":1,"settings":{{"combine.b":1}}}}"#
            )),
            TrustFileErrorKind::Approval,
            "manifests[0].settings has a key that isn't a settings key",
        ),
    ];
    for (text, kind, detail) in cases {
        let error = parse_trust_file(text.as_bytes()).unwrap_err();
        assert_eq!(
            (error.kind, error.detail.as_str()),
            (kind, detail),
            "{}",
            &text[..text.len().min(100)]
        );
    }
    let many = (0..65)
        .map(|i| {
            format!(r#"{{"scope":"host","name":"p{i}","release":"1.0.0","hash":"{h}","at_ms":1}}"#)
        })
        .collect::<Vec<_>>()
        .join(",");
    let error = parse_trust_file(install(&many).as_bytes()).unwrap_err();
    assert_eq!(error.detail, "plugins holds 65 installs; the limit is 64");
}

fn value(space: &str, key: &str, value: serde_json::Value, at_ms: u64) -> ValueApproval {
    ValueApproval {
        space: space.to_owned(),
        key: key.to_owned(),
        value,
        at_ms,
    }
}

#[test]
fn value_approvals_are_added_sorted_and_encoded_after_the_manifests() {
    let empty = TrustFile::empty();
    assert!(
        !empty.encode().contains("values"),
        "empty values are omitted"
    );
    let file = empty
        .with_approval(approval(1, Origin::User, 5))
        .with_value(value("/work/p", "jira.project", json!("PROJ"), 10))
        .with_value(value("/work/a", "jira.project", json!("OTHER"), 20))
        .with_value(value("/work/p", "gh.limit", json!(5), 30));
    let spaces: Vec<_> = file
        .values()
        .iter()
        .map(|v| (v.space.as_str(), v.key.as_str()))
        .collect();
    assert_eq!(
        spaces,
        [
            ("/work/a", "jira.project"),
            ("/work/p", "gh.limit"),
            ("/work/p", "jira.project")
        ]
    );
    let text = file.encode();
    assert!(text.find("\"manifests\"").unwrap() < text.find("\"values\"").unwrap());
    assert!(text.contains(
        "    {\n      \"space\": \"/work/a\",\n      \"key\": \"jira.project\",\n      \"value\": \"OTHER\",\n      \"at_ms\": 20\n    }"
    ));
    assert_eq!(parse_trust_file(text.as_bytes()).unwrap(), file);
}

#[test]
fn a_repeated_value_approval_takes_the_newer_time() {
    let file = TrustFile::empty().with_value(value("/work/p", "a.b", json!("x"), 10));
    let newer = file.with_value(value("/work/p", "a.b", json!("x"), 99));
    assert_eq!(newer.values().len(), 1);
    assert_eq!(newer.values()[0].at_ms, 99);
    let older = newer.with_value(value("/work/p", "a.b", json!("x"), 1));
    assert_eq!(older, newer);
    let other = newer.with_value(value("/work/p", "a.b", json!("y"), 1));
    assert_eq!(other.values().len(), 2);
}

#[test]
fn past_the_value_cap_the_oldest_value_goes() {
    let mut file = TrustFile::empty();
    for i in 0..VALUE_APPROVALS_MAX as u64 {
        file = file.with_value(value("/work/p", "a.b", json!(i), 100 + i));
    }
    assert_eq!(file.values().len(), VALUE_APPROVALS_MAX);
    let file = file.with_value(value("/work/p", "a.b", json!("new"), 10_000));
    assert_eq!(file.values().len(), VALUE_APPROVALS_MAX);
    assert!(!file.values().iter().any(|v| v.value == json!(0)));
    assert!(file.values().iter().any(|v| v.value == json!("new")));
}

/// With a clock set back, those just approved are the oldest.
#[test]
fn values_approved_together_stay_together_or_none_is_added() {
    let values = |n: std::ops::Range<u64>, at_ms| -> Vec<_> {
        n.map(|i| value("/work/p", "a.b", json!(i), at_ms))
            .collect()
    };
    let empty = TrustFile::empty();
    let full = empty.with_values(&values(0..4096, 100)).unwrap();
    let next = full.with_values(&values(5_000..5_002, 1)).unwrap();
    assert_eq!(next.values().len(), VALUE_APPROVALS_MAX);
    for n in [5_000, 5_001] {
        assert!(next.values().iter().any(|v| v.value == json!(n)), "{n}");
    }
    assert_eq!(empty.with_values(&values(0..4097, 100)), None);
}

#[test]
fn values_are_shed_after_agent_approvals_and_before_user_approvals() {
    let mut settings = BTreeMap::new();
    for i in 0..32 {
        settings.insert(format!("a.k{i}"), json!("v".repeat(4_000)));
    }
    let fat = |n: u64, origin, at_ms| ManifestApproval {
        settings: settings.clone(),
        ..approval(n, origin, at_ms)
    };
    let mut records: Vec<_> = (0..30u64).map(|i| fat(i, Origin::User, 10 + i)).collect();
    records.extend((0..30u64).map(|i| fat(100 + i, Origin::Agent, 1_000 + i)));
    let mut file = file_of(&records);
    for i in 0..3u64 {
        file = file.with_value(value(
            "/work/p",
            "a.b",
            json!(format!("{i}{}", "v".repeat(3_990))),
            50 + i,
        ));
    }
    assert_eq!(file.values().len(), 3);
    // Grow with agent approvals until the file is over the cap: agent records go first.
    for i in 0..10u64 {
        file = file.with_approval(fat(300 + i, Origin::Agent, 2_000 + i));
    }
    assert!(file.encode().len() <= 8 * 1024 * 1024);
    assert_eq!(file.values().len(), 3, "a value outlives agent approvals");
    // With no agent record left, the next growth sheds values before user approvals.
    let user_only = file_of(
        &(0..60u64)
            .map(|i| fat(i, Origin::User, 10 + i))
            .collect::<Vec<_>>(),
    );
    let mut grown = user_only;
    for i in 0..3u64 {
        grown = grown.with_value(value(
            "/work/p",
            "a.b",
            json!(format!("{i}{}", "v".repeat(3_990))),
            50 + i,
        ));
    }
    for i in 0..10u64 {
        grown = grown.with_approval(fat(400 + i, Origin::User, 3_000 + i));
    }
    assert!(grown.encode().len() <= 8 * 1024 * 1024);
    assert!(grown.values().is_empty(), "values go before user approvals");
    assert!(
        grown
            .manifests()
            .iter()
            .filter(|r| r.origin == Origin::User)
            .count()
            >= 30
    );
}

#[test]
fn values_parse_strictly() {
    let ok = json!({ "version": 1, "values": [
        { "space": "/work/p", "key": "a.b", "value": "x", "at_ms": 1 },
        { "space": "/work/p", "key": "a.b", "value": 5, "at_ms": 2 },
        { "space": "/work/p", "key": "a.b", "value": false, "at_ms": 3 } ] });
    let file = parse_trust_file(ok.to_string().as_bytes()).unwrap();
    assert_eq!(file.values().len(), 3);

    let one = |item: serde_json::Value| json!({ "version": 1, "values": [item] }).to_string();
    let bad = |text: String| {
        let error = parse_trust_file(text.as_bytes()).unwrap_err();
        assert_eq!(error.kind, TrustFileErrorKind::Value, "{error}");
        assert_eq!(error.kind.as_str(), "value");
        error.detail
    };
    let good = || json!({ "space": "/work/p", "key": "a.b", "value": "x", "at_ms": 1 });
    let with = |field: &str, v: serde_json::Value| {
        let mut item = good();
        item[field] = v;
        item
    };
    for (field, wrong) in [
        ("space", json!("relative")),
        ("space", json!(5)),
        ("key", json!("NoNamespace")),
        ("value", json!(null)),
        ("value", json!(["x"])),
        ("value", json!({ "a": 1 })),
        ("value", json!("x".repeat(4_097))),
        ("at_ms", json!(-1)),
        ("at_ms", json!("1")),
        ("extra", json!(1)),
    ] {
        bad(one(with(field, wrong)));
    }
    let mut missing = good();
    missing.as_object_mut().unwrap().remove("value");
    assert_eq!(bad(one(missing)), "values[0].value is missing");
    assert_eq!(
        bad(json!({ "version": 1, "values": [good(), good()] }).to_string()),
        "values[1] repeats values[0]"
    );
    let not_a_list = parse_trust_file(json!({ "version": 1, "values": {} }).to_string().as_bytes());
    assert_eq!(not_a_list.unwrap_err().kind, TrustFileErrorKind::Schema);
    assert!(parse_trust_file(one(with("value", json!("x".repeat(4_096)))).as_bytes()).is_ok());
    let many: Vec<_> = (0..=VALUE_APPROVALS_MAX)
        .map(|i| json!({ "space": "/work/p", "key": "a.b", "value": i, "at_ms": 1 }))
        .collect();
    assert_eq!(
        bad(json!({ "version": 1, "values": many }).to_string()),
        "values holds more than 4096 records"
    );
}

#[test]
fn existing_encodings_stay_byte_identical() {
    let text = file_of(&[approval(1, Origin::User, 5)]).encode();
    assert!(!text.contains("values"));
    let reparsed = parse_trust_file(text.as_bytes()).unwrap();
    assert_eq!(reparsed.encode(), text);
    assert!(reparsed.values().is_empty());
}

fn popup(n: u64, at_ms: u64) -> PopupApproval {
    PopupApproval {
        plugin: "github".to_owned(),
        release: Release {
            major: 2,
            minor: 5,
            patch: 0,
        },
        panel_type: "pr-detail".to_owned(),
        hash: hash(n),
        at_ms,
    }
}

#[test]
fn popup_approvals_are_added_once_and_encoded_after_the_manifests() {
    let base = file_of(&[approval(1, Origin::User, 5)]);
    assert!(
        !base.encode().contains("popups"),
        "an old file stays as it is"
    );
    let file = base
        .with_popup(popup(9, 10))
        .with_popup(popup(2, 20))
        .with_popup(popup(9, 30))
        .with_value(value("/work/p", "a.b", json!(1), 1));
    let at: Vec<_> = file
        .popups()
        .iter()
        .map(|held| (held.hash.clone(), held.at_ms))
        .collect();
    assert_eq!(at, [(hash(2), 20), (hash(9), 10)]);
    let text = file.encode();
    assert_eq!(parse_trust_file(text.as_bytes()).unwrap(), file);
    let place = |name: &str| text.find(&format!("\"{name}\"")).unwrap();
    assert!(place("manifests") < place("popups") && place("popups") < place("values"));
    let one = json!({ "plugin": "github", "release": "2.5.0", "panel_type": "pr-detail",
        "hash": hash(2), "at_ms": 20 });
    let whole: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(whole["popups"][0], one);
    // The two kinds of approval don't stand in for each other, whatever their hashes.
    assert!(file.approval(&hash(9)).is_none());
    assert_eq!(file.manifests().len(), 1);
}

#[test]
fn past_the_popup_cap_the_oldest_goes() {
    let popups: Vec<_> = (0..POPUP_APPROVALS_MAX as u64)
        .map(|n| {
            json!({ "plugin": "github", "release": "2.5.0", "panel_type": "pr-detail",
                "hash": hash(n), "at_ms": 100 + n })
        })
        .collect();
    let text = |popups: &[serde_json::Value]| json!({ "version": 1, "popups": popups }).to_string();
    let full = parse_trust_file(text(&popups).as_bytes()).unwrap();
    let next = full.with_popup(popup(5_000, 9_000));
    assert_eq!(next.popups().len(), POPUP_APPROVALS_MAX);
    assert!(!next.popups().iter().any(|held| held.hash == hash(0)));
    assert!(next.popups().iter().any(|held| held.hash == hash(5_000)));
    // The new one stays although the clock ran behind, and the oldest other one goes.
    let next = full.with_popup(popup(5_000, 1));
    assert_eq!(next.popups().len(), POPUP_APPROVALS_MAX);
    assert!(!next.popups().iter().any(|held| held.hash == hash(0)));
    assert!(next.popups().iter().any(|held| held.hash == hash(5_000)));
}

#[test]
fn a_full_file_sheds_popups_after_values_and_before_the_users_approvals() {
    let fat = |n: u64, origin, size: usize| ManifestApproval {
        settings: (0..size.div_ceil(4_000))
            .map(|i| {
                let len = (size - i * 4_000).min(4_000);
                (format!("a.k{i:02}"), json!("v".repeat(len)))
            })
            .collect(),
        ..approval(n, origin, 1_000 + n)
    };
    let mut held: Vec<_> = (0..66).map(|n| fat(n, Origin::User, 124_000)).collect();
    held.push(fat(100, Origin::Agent, 124_000));
    let file = file_of(&held).with_popup(popup(1, 1)).with_value(value(
        "/work/p",
        "a.b",
        json!("x".repeat(600)),
        1,
    ));
    // Adds a record that is up to 60 bytes too much, so that one eviction is enough.
    let cost = |n: u64, size: usize| {
        let one = file_of(&[approval(1, Origin::User, 1)]);
        let two = one.with_approval(fat(n, Origin::User, size));
        two.encode().len() - one.encode().len()
    };
    let over = |file: &TrustFile, n: u64| {
        let limit = TRUST_MAX_BYTES + 60 - file.encode().len();
        let mut size = 128_000.min(limit);
        while cost(n, size) > limit {
            size -= ((cost(n, size) - limit) / 2).max(1);
        }
        assert!(cost(n, size) > limit - 60, "the record fits");
        file.with_approval(fat(n, Origin::User, size))
    };
    let left = |file: &TrustFile| {
        let agents = |held: &&ManifestApproval| held.origin == Origin::Agent;
        let agents = file.manifests().iter().filter(agents).count();
        let users = file.manifests().len() - agents;
        (agents, file.values().len(), file.popups().len(), users)
    };
    assert_eq!(left(&file), (1, 1, 1, 66));
    let file = over(&file, 200);
    assert_eq!(left(&file), (0, 1, 1, 67));
    let file = over(&file, 201);
    assert_eq!(left(&file), (0, 0, 1, 68));
    let file = over(&file, 202);
    assert_eq!(left(&file), (0, 0, 0, 69));
    // A popup approval that has no room takes the oldest of the user's others, never itself.
    for at_ms in [1, 9_000] {
        let next = file.with_popup(popup(7, at_ms));
        assert_eq!(left(&next), (0, 0, 1, 68), "{at_ms}");
        assert!(next.approval(&hash(0)).is_none());
        assert!(next.encode().len() <= TRUST_MAX_BYTES);
        let again = next.with_popup(popup(8, at_ms));
        assert_eq!(again.popups().last().unwrap().hash, hash(8), "{at_ms}");
    }
    // Nor does a value or an approval of the user's, but an agent's takes none of the user's.
    let next = file.with_value(value("/work/p", "a.b", json!("x".repeat(600)), 1));
    assert_eq!(left(&next), (0, 1, 0, 68));
    let next = file.with_approval(ManifestApproval {
        at_ms: 0,
        ..fat(300, Origin::User, 100_000)
    });
    assert!(next.approval(&hash(300)).is_some() && next.approval(&hash(0)).is_none());
    let next = file.with_approval(fat(301, Origin::Agent, 100_000));
    assert_eq!(next, file);
}

#[test]
fn popups_parse_strictly() {
    let good = || {
        json!({ "plugin": "github", "release": "2.5.0", "panel_type": "pr-detail",
            "hash": hash(1), "at_ms": 1 })
    };
    let bad = |items: serde_json::Value| {
        let text = json!({ "version": 1, "popups": items }).to_string();
        let error = parse_trust_file(text.as_bytes()).unwrap_err();
        assert_eq!(error.kind, TrustFileErrorKind::Popup, "{error}");
        assert_eq!(error.kind.as_str(), "popup");
        error.detail
    };
    for (field, wrong) in [
        ("plugin", json!("GitHub")),
        ("release", json!("2.5")),
        ("panel_type", json!("PR detail")),
        ("hash", json!("ABC")),
        ("at_ms", json!(-1)),
        // Whoever edits the file can't limit a record to a space, or widen a space's.
        ("space", json!("/work/p")),
    ] {
        let mut item = good();
        item[field] = wrong;
        bad(json!([item]));
    }
    let mut missing = good();
    missing.as_object_mut().unwrap().remove("panel_type");
    assert_eq!(bad(json!([missing])), "popups[0].panel_type is missing");
    assert_eq!(bad(json!([good(), good()])), "popups[1] repeats popups[0]");
    let many: Vec<_> = (0..=POPUP_APPROVALS_MAX as u64)
        .map(|n| {
            let mut item = good();
            item["hash"] = json!(hash(n));
            item
        })
        .collect();
    assert_eq!(bad(json!(many)), "popups holds more than 1024 records");
}

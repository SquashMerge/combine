//! settings.json's CLI allowlist: the strict parse, the canonical JSON and the definition
//! hash, the approvals and how a loader's args fill a template.

use combined::model::{
    parse_host_settings, ArgWord, CliEntry, EntryState, HostSettings, NotFoundExit, OutputFormat,
    SettingsErrorKind, Slot, SourceMode,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn parse(value: &Value) -> Result<HostSettings, combined::model::SettingsError> {
    parse_host_settings(&value.to_string())
}

fn settings_with(entry: Value) -> Value {
    json!({"version": 1, "cli": [entry]})
}

fn entry_of(entry: Value) -> CliEntry {
    parse(&settings_with(entry))
        .expect("valid settings")
        .entries()[0]
        .clone()
}

fn full_entry() -> Value {
    json!({
        "label": "git-log",
        "program": "/usr/bin/git",
        "args": ["log", "--max-count", "{count}", "--grep", "{pattern}", "{kind}"],
        "slots": {
            "count": {"type": "integer", "min": 1, "max": 50},
            "pattern": {"type": "string", "pattern": "[a-z]+"},
            "kind": {"type": "one_of", "values": ["oneline", "full"]}
        },
        "env": {"GIT_PAGER": "cat", "TOKEN": "SECRET-155-KEY"},
        "timeout_ms": 5000,
        "ttl_ms": 0,
        "output": "json"
    })
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn a_valid_settings_file_parses_every_field() {
    let hash = "a".repeat(64);
    let settings = parse(&json!({
        "version": 1,
        "cli": [full_entry(), {"label": "plain", "program": "/bin/date"}],
        "approvals": {"git-log": hash, "gone": "b".repeat(64)}
    }))
    .expect("valid");
    let [git, plain] = settings.entries() else {
        panic!("two entries");
    };
    assert_eq!(git.label, "git-log");
    assert_eq!(git.program, "/usr/bin/git");
    assert_eq!(
        git.args,
        [
            ArgWord::Literal("log".to_owned()),
            ArgWord::Literal("--max-count".to_owned()),
            ArgWord::Slot("count".to_owned()),
            ArgWord::Literal("--grep".to_owned()),
            ArgWord::Slot("pattern".to_owned()),
            ArgWord::Slot("kind".to_owned()),
        ]
    );
    assert_eq!(git.slots["count"], Slot::Integer { min: 1, max: 50 });
    match &git.slots["pattern"] {
        Slot::String(pattern) => {
            assert_eq!(pattern.text(), "[a-z]+");
            assert!(pattern.matches_whole("abc"));
            assert!(!pattern.matches_whole("abc1"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        git.slots["kind"],
        Slot::OneOf(vec!["oneline".to_owned(), "full".to_owned()])
    );
    assert_eq!(git.env["TOKEN"], "SECRET-155-KEY");
    assert_eq!(git.timeout_ms, Some(5000));
    assert_eq!(git.ttl_ms, Some(0));
    assert_eq!(git.output, Some(OutputFormat::Json));
    assert_eq!(git.definition_hash.len(), 64);

    assert_eq!(plain.timeout_ms_or_default(), 8_000);
    assert_eq!(plain.ttl_ms_or_default(), 10_000);
    assert_eq!(plain.output_or_default(), OutputFormat::Text);
    assert!(plain.args.is_empty() && plain.slots.is_empty() && plain.env.is_empty());

    assert_eq!(settings.entry("plain"), Some(plain));
    assert_eq!(settings.entry("nope"), None);
    assert_eq!(settings.approvals().len(), 2);
    assert_eq!(settings.orphans(), ["gone"]);

    let empty = parse_host_settings(r#"{"version":1}"#).expect("empty");
    assert_eq!(empty, HostSettings::empty());
}

#[test]
fn timeouts_keep_their_approvals() {
    let canonical = r#"{"args":[],"env":{},"label":"a","program":"/bin/a","slots":{}}"#;
    let hash = hex(canonical.as_bytes());
    let text = json!({"version": 1, "cli": [
        {"label": "a", "program": "/bin/a"},
        {"label": "slow", "program": "/bin/a", "timeout_ms": 30_000}
    ], "approvals": {"a": hash}});
    let settings = parse_host_settings(&text.to_string()).expect("settings");
    let [plain, slow] = settings.entries() else {
        panic!("two entries");
    };
    assert_eq!(plain.definition_hash, hash);
    assert_eq!(settings.state(plain), EntryState::Approved);
    assert_eq!(plain.timeout_ms_or_default(), 8_000);
    assert_eq!(slow.timeout_ms_or_default(), 30_000);

    let server = |timeout: u64| {
        json!({"version": 1, "mcp": {"servers": [{"transport": "stdio", "label": "m",
            "program": "/bin/a", "cwd": "/work", "timeout_ms": timeout}]}})
        .to_string()
    };
    assert!(parse_host_settings(&server(8_000)).is_ok());
    assert_eq!(
        refusal_of(&server(8_001)),
        (
            SettingsErrorKind::Entry,
            "mcp.servers[0].timeout_ms must be from 1 to 8000".to_owned()
        )
    );
}

fn refusal_of(text: &str) -> (SettingsErrorKind, String) {
    let error = parse_host_settings(text).expect_err("a refusal");
    (error.kind, error.detail)
}

fn entry_refusal(entry: Value) -> String {
    let (kind, detail) = refusal_of(&settings_with(entry).to_string());
    assert_eq!(kind, SettingsErrorKind::Entry, "{detail}");
    detail
}

#[test]
fn each_refusal_has_its_kind_and_message() {
    let big = format!(r#"{{"version":1,"pad":"{}"}}"#, "x".repeat(1_048_577));
    let (kind, detail) = refusal_of(&big);
    assert_eq!(kind, SettingsErrorKind::TooLarge);
    assert_eq!(
        detail,
        format!("settings.json is {} bytes; the limit is 1048576", big.len())
    );

    assert_eq!(
        refusal_of("{\n  \"version\": 1,\n  oops"),
        (
            SettingsErrorKind::Json,
            "settings.json isn't valid JSON (line 3, column 3)".to_owned()
        )
    );

    for text in [r#"{"version":2}"#, r#"{}"#, r#"[]"#, r#"{"version":"1"}"#] {
        assert_eq!(
            refusal_of(text),
            (
                SettingsErrorKind::Version,
                "settings.json must be an object whose version is 1".to_owned()
            ),
            "{text}"
        );
    }

    assert_eq!(
        refusal_of("{\"version\": 1,\n \"extra\": 1}"),
        (
            SettingsErrorKind::Schema,
            "settings.json doesn't follow the schema at line 2, column 8: a field is unknown, missing or of the wrong type".to_owned()
        )
    );
    let (kind, _) = refusal_of(r#"{"version":1,"cli":[{"label":"a"}]}"#);
    assert_eq!(kind, SettingsErrorKind::Schema);

    let many = json!({"version": 1, "cli": (0..65).map(|i| json!({"label": format!("a{i}"), "program": "/bin/a"})).collect::<Vec<_>>()});
    assert_eq!(
        refusal_of(&many.to_string()),
        (
            SettingsErrorKind::Entry,
            "cli holds 65 entries; the limit is 64".to_owned()
        )
    );

    let relative = entry_refusal(json!({"label": "a", "program": "git"}));
    assert_eq!(
        relative,
        "cli[0].program must be an absolute path of at most 4096 bytes with no NUL"
    );
    let bad_label = entry_refusal(json!({"label": "-a", "program": "/bin/a"}));
    assert_eq!(
        bad_label,
        "cli[0].label must be 1 to 64 bytes of a-z, 0-9 and -, starting with a letter or digit"
    );

    let duplicate = json!({"version": 1, "cli": [
        {"label": "a", "program": "/bin/a"},
        {"label": "a", "program": "/bin/b"}
    ]});
    assert_eq!(
        refusal_of(&duplicate.to_string()),
        (
            SettingsErrorKind::Entry,
            "cli[1].label repeats the label of cli[0]".to_owned()
        )
    );

    let undeclared = entry_refusal(json!({"label": "a", "program": "/bin/a", "args": ["{who}"]}));
    assert_eq!(
        undeclared,
        "cli[0].args[0] names the slot who, which slots doesn't declare"
    );
    let slot = json!({"type": "string", "pattern": "x"});
    let embedded = entry_refusal(json!({
        "label": "a", "program": "/bin/a", "args": ["--repo={repo}"], "slots": {"repo": slot}
    }));
    assert_eq!(
        embedded,
        "cli[0].args[0] puts a slot inside a longer word; a slot must be a whole argument"
    );
    let unused = entry_refusal(json!({
        "label": "a", "program": "/bin/a", "slots": {"repo": slot}
    }));
    assert_eq!(
        unused,
        "cli[0].slots.repo is declared but args never uses it"
    );

    let comment = entry_refusal(json!({
        "label": "a", "program": "/bin/a", "args": ["{p}"],
        "slots": {"p": {"type": "string", "pattern": "(?x)a # c"}}
    }));
    assert_eq!(
        comment,
        "cli[0].slots.p.pattern isn't a regular expression the daemon's regex engine accepts"
    );
    let unclosed = entry_refusal(json!({
        "label": "a", "program": "/bin/a", "args": ["{p}"],
        "slots": {"p": {"type": "string", "pattern": "("}}
    }));
    assert_eq!(unclosed, comment);

    assert_eq!(
        entry_refusal(json!({"label": "a", "program": "/bin/a", "timeout_ms": 30_001})),
        "cli[0].timeout_ms must be from 1 to 30000"
    );
    assert_eq!(
        entry_refusal(json!({"label": "a", "program": "/bin/a", "ttl_ms": 3_600_001})),
        "cli[0].ttl_ms must be from 0 to 3600000"
    );
    assert_eq!(
        entry_refusal(json!({"label": "a", "program": "/bin/a", "env": {"A=B": "x"}})),
        "cli[0].env has a name that is empty, over 256 bytes, or holds = or NUL"
    );
    assert_eq!(
        entry_refusal(json!({
            "label": "a", "program": "/bin/a", "args": ["{n}"],
            "slots": {"n": {"type": "integer", "min": 5, "max": 1}}
        })),
        "cli[0].slots.n: an integer slot takes min and max, with min at most max, and nothing else"
    );
    assert_eq!(
        entry_refusal(json!({
            "label": "a", "program": "/bin/a", "args": ["{n}"],
            "slots": {"n": {"type": "float"}}
        })),
        "cli[0].slots.n.type must be string, one_of or integer"
    );
    assert_eq!(
        entry_refusal(json!({
            "label": "a", "program": "/bin/a", "args": ["{n}"],
            "slots": {"n": {"type": "one_of", "values": ["a", "a"]}}
        })),
        "cli[0].slots.n: a one_of slot takes 1 to 64 distinct values of at most 4096 bytes with no NUL, and nothing else"
    );

    let approvals = json!({"version": 1, "approvals": {"a": "ABC"}});
    assert_eq!(
        refusal_of(&approvals.to_string()),
        (
            SettingsErrorKind::Approvals,
            "an approval in approvals isn't 64 lowercase hex digits".to_owned()
        )
    );
    assert_eq!(
        parse_host_settings(&big)
            .expect_err("refused")
            .to_string()
            .split(':')
            .next(),
        Some("too_large")
    );
}

#[test]
fn the_definition_hash_is_sha256_of_the_canonical_json() {
    let entry = entry_of(full_entry());
    let canonical = concat!(
        r#"{"args":["log","--max-count","{count}","--grep","{pattern}","{kind}"],"#,
        r#""env":{"GIT_PAGER":"cat","TOKEN":"SECRET-155-KEY"},"label":"git-log","#,
        r#""output":"json","program":"/usr/bin/git","slots":{"count":{"max":50,"min":1,"type":"integer"},"#,
        r#""kind":{"type":"one_of","values":["oneline","full"]},"pattern":{"pattern":"[a-z]+","type":"string"}},"#,
        r#""timeout_ms":5000,"ttl_ms":0}"#
    );
    assert_eq!(entry.canonical_json(), canonical);
    assert_eq!(entry.definition_hash, hex(canonical.as_bytes()));

    let bare = entry_of(json!({"label": "a", "program": "/bin/a"}));
    let text = r#"{"args":[],"env":{},"label":"a","program":"/bin/a","slots":{}}"#;
    assert_eq!(bare.canonical_json(), text);
    assert_eq!(bare.definition_hash, hex(text.as_bytes()));
}

#[test]
fn the_hash_ignores_formatting_and_key_order() {
    let compact = entry_of(full_entry());
    let reordered = r#"
    {
      "approvals": {},
      "cli": [ {
        "output": "json", "ttl_ms": 0, "timeout_ms": 5000,
        "env": {"TOKEN": "SECRET-155-KEY", "GIT_PAGER": "cat"},
        "slots": {
          "kind": {"values": ["oneline", "full"], "type": "one_of"},
          "pattern": {"pattern": "[a-z]+", "type": "string"},
          "count": {"max": 50, "min": 1, "type": "integer"}
        },
        "args": ["log", "--max-count", "{count}", "--grep", "{pattern}", "{kind}"],
        "program": "/usr/bin/git", "label": "git-log"
      } ],
      "version": 1
    }"#;
    let other = parse_host_settings(reordered).expect("valid");
    assert_eq!(other.entries()[0].definition_hash, compact.definition_hash);

    let empty_and_absent = entry_of(json!({
        "label": "a", "program": "/bin/a", "args": [], "slots": {}, "env": {}
    }));
    assert_eq!(
        empty_and_absent.definition_hash,
        entry_of(json!({"label": "a", "program": "/bin/a"})).definition_hash
    );
}

#[test]
fn a_changed_definition_changes_the_hash() {
    let base = full_entry();
    let hash = entry_of(base.clone()).definition_hash;
    let edits: [(&str, Value); 9] = [
        ("label", json!("git-logs")),
        ("program", json!("/usr/bin/git2")),
        ("args", json!(["log", "{count}", "{pattern}", "{kind}"])),
        (
            "env",
            json!({"GIT_PAGER": "less", "TOKEN": "SECRET-155-KEY"}),
        ),
        ("timeout_ms", json!(4000)),
        ("ttl_ms", json!(1)),
        ("output", json!("text")),
        (
            "slots",
            json!({
                "count": {"type": "integer", "min": 1, "max": 51},
                "pattern": {"type": "string", "pattern": "[a-z]+"},
                "kind": {"type": "one_of", "values": ["oneline", "full"]}
            }),
        ),
        (
            "slots",
            json!({
                "count": {"type": "integer", "min": 1, "max": 50},
                "pattern": {"type": "string", "pattern": "[a-z]*"},
                "kind": {"type": "one_of", "values": ["oneline", "full"]}
            }),
        ),
    ];
    for (field, value) in edits {
        let mut edited = base.clone();
        edited[field] = value;
        assert_ne!(entry_of(edited).definition_hash, hash, "{field}");
    }
    let mut unset = base.clone();
    unset.as_object_mut().expect("object").remove("ttl_ms");
    assert_ne!(entry_of(unset).definition_hash, hash);
}

#[test]
fn entry_states_follow_the_approvals() {
    let entry = entry_of(full_entry());
    let other = entry_of(json!({"label": "other", "program": "/bin/a"}));
    let settings = parse(&json!({
        "version": 1,
        "cli": [full_entry(), {"label": "other", "program": "/bin/a"}, {"label": "new", "program": "/bin/n"}],
        "approvals": {
            "git-log": entry.definition_hash,
            "other": "0".repeat(64),
            "zed": "1".repeat(64),
            "abc": "2".repeat(64)
        }
    }))
    .expect("valid");
    assert_eq!(settings.state(&entry), EntryState::Approved);
    assert_eq!(settings.state(&other), EntryState::Changed);
    assert_eq!(
        settings.state(settings.entry("new").expect("entry")),
        EntryState::Pending
    );
    assert_eq!(settings.orphans(), ["abc", "zed"]);
    for (state, text) in [
        (EntryState::Approved, "approved"),
        (EntryState::Pending, "pending"),
        (EntryState::Changed, "changed"),
    ] {
        assert_eq!(state.as_str(), text);
    }
}

#[test]
fn args_resolve_against_the_slots() {
    let entry = entry_of(full_entry());
    let ok = json!({"count": 7, "pattern": "fix", "kind": "full"}).to_string();
    assert_eq!(
        entry.resolve(Some(&ok)).expect("resolved"),
        ["log", "--max-count", "7", "--grep", "fix", "full"]
    );

    let names = "count, kind, pattern";
    let cases: [(Option<&str>, String); 11] = [
        (None, "git-log: args.count is missing".to_owned()),
        (
            Some("[1]"),
            format!("git-log: args must be an object of its slots ({names})"),
        ),
        (
            Some("not json"),
            format!("git-log: args must be an object of its slots ({names})"),
        ),
        (
            Some(r#"{"count":1,"pattern":"a","kind":"full","SECRET-155-KEY":1}"#),
            format!("git-log: args has a key that isn't one of its slots ({names})"),
        ),
        (
            Some(r#"{"pattern":"a","kind":"full"}"#),
            "git-log: args.count is missing".to_owned(),
        ),
        (
            Some(r#"{"count":51,"pattern":"a","kind":"full"}"#),
            "git-log: args.count must be an integer from 1 to 50".to_owned(),
        ),
        (
            Some(r#"{"count":1.5,"pattern":"a","kind":"full"}"#),
            "git-log: args.count must be an integer from 1 to 50".to_owned(),
        ),
        (
            Some(r#"{"count":1,"pattern":"A1","kind":"full"}"#),
            "git-log: args.pattern must be a string that matches the slot's pattern".to_owned(),
        ),
        (
            Some(r#"{"count":1,"pattern":"a","kind":"brief"}"#),
            "git-log: args.kind must be one of the slot's values".to_owned(),
        ),
        (
            Some(r#"{"count":1,"pattern":"a","kind":1}"#),
            "git-log: args.kind must be one of the slot's values".to_owned(),
        ),
        (
            Some(&"x".repeat(16_385)),
            "git-log: args is 16385 bytes of JSON text; the limit is 16384".to_owned(),
        ),
    ];
    for (args, message) in cases {
        assert_eq!(entry.resolve(args), Err(message.clone()), "{args:?}");
        assert!(!message.contains("SECRET-155-KEY"));
    }

    let plain = entry_of(json!({"label": "plain", "program": "/bin/date", "args": ["-u"]}));
    assert_eq!(plain.resolve(None).expect("resolved"), ["-u"]);
    assert_eq!(plain.resolve(Some("{}")).expect("resolved"), ["-u"]);
    for args in [r#"{"a":1}"#, "[]", "3"] {
        assert_eq!(
            plain.resolve(Some(args)),
            Err("plain: takes no args".to_owned()),
            "{args}"
        );
    }
}

#[test]
fn an_entry_without_mode_keeps_its_hash_and_an_explicit_run_changes_it() {
    let bare = entry_of(json!({"label": "a", "program": "/bin/a"}));
    assert_eq!(bare.mode, None);
    assert_eq!(bare.mode_or_default(), SourceMode::Run);
    let text = r#"{"args":[],"env":{},"label":"a","program":"/bin/a","slots":{}}"#;
    assert_eq!(bare.canonical_json(), text);
    assert_eq!(bare.definition_hash, hex(text.as_bytes()));

    let run = entry_of(json!({"label": "a", "program": "/bin/a", "mode": "run"}));
    assert_eq!(run.mode_or_default(), SourceMode::Run);
    assert_eq!(
        run.canonical_json(),
        r#"{"args":[],"env":{},"label":"a","mode":"run","program":"/bin/a","slots":{}}"#
    );
    assert_ne!(run.definition_hash, bare.definition_hash);
}

#[test]
fn a_stream_entry_writes_mode_between_label_and_output() {
    let stream = entry_of(json!({"label": "a", "program": "/bin/a", "mode": "stream"}));
    assert_eq!(stream.mode_or_default(), SourceMode::Stream);
    let text = r#"{"args":[],"env":{},"label":"a","mode":"stream","program":"/bin/a","slots":{}}"#;
    assert_eq!(stream.canonical_json(), text);
    assert_eq!(stream.definition_hash, hex(text.as_bytes()));

    let run = entry_of(json!({"label": "a", "program": "/bin/a", "mode": "run", "output": "json"}));
    assert!(run
        .canonical_json()
        .contains(r#""label":"a","mode":"run","output":"json","program""#));
}

#[test]
fn a_stream_entry_takes_no_output_timeout_or_ttl() {
    for extra in [
        json!({"output": "text"}),
        json!({"timeout_ms": 1000}),
        json!({"ttl_ms": 0}),
    ] {
        let mut entry = json!({"label": "a", "program": "/bin/a", "mode": "stream"});
        entry[extra
            .as_object()
            .expect("an object")
            .keys()
            .next()
            .expect("a key")
            .as_str()] = extra
            .as_object()
            .expect("an object")
            .values()
            .next()
            .expect("a value")
            .clone();
        assert_eq!(
            entry_refusal(entry),
            "cli[0]: a stream entry takes no output, timeout_ms or ttl_ms"
        );
    }
    let (kind, _) = refusal_of(
        &settings_with(json!({"label": "a", "program": "/bin/a", "mode": "watch"})).to_string(),
    );
    assert_eq!(kind, SettingsErrorKind::Schema);
}

#[test]
fn a_not_found_exit_parses_and_changes_the_definition_hash_only_when_set() {
    let plain = json!({"label": "look", "program": "/bin/look"});
    let declared = json!({
        "label": "look", "program": "/bin/look",
        "not_found": {"status": 1, "check": "probe"}
    });
    let probe = json!({"label": "probe", "program": "/bin/probe"});
    let settings = parse(&json!({"version": 1, "cli": [declared, probe]})).expect("valid");
    let look = settings.entry("look").unwrap();
    assert_eq!(
        look.not_found,
        Some(NotFoundExit {
            status: 1,
            check: "probe".to_owned()
        })
    );
    assert!(look
        .canonical_json()
        .contains(r#""not_found":{"check":"probe","status":1}"#));
    let bare = entry_of(plain);
    assert!(!bare.canonical_json().contains("not_found"));
    assert_ne!(bare.definition_hash, look.definition_hash);
}

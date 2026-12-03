//! `combine approvals` keeps its own copy of the daemon's settings.json parse, checks, canonical
//! JSON and hash. This pins the two copies to one answer over one fixture set, so `approve`
//! never approves a file the daemon refuses, and both hash an entry to the same bytes.

use combine_cli::settings;
use combined::model;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

enum Expect {
    Entries(usize),
    Refused(&'static str, &'static str),
}

struct Fixture {
    name: &'static str,
    text: String,
    expect: Expect,
}

fn entry(label: &str) -> Value {
    json!({"label": label, "program": "/bin/date"})
}

fn with(extra: Value) -> Value {
    let mut base = entry("a");
    for (key, value) in extra.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}

fn file(entry: Value) -> String {
    json!({"version": 1, "cli": [entry]}).to_string()
}

fn ok(name: &'static str, text: String, entries: usize) -> Fixture {
    Fixture {
        name,
        text,
        expect: Expect::Entries(entries),
    }
}

fn refused(name: &'static str, text: String, kind: &'static str, detail: &'static str) -> Fixture {
    Fixture {
        name,
        text,
        expect: Expect::Refused(kind, detail),
    }
}

fn slots_entry(slots: Value, args: Value) -> Value {
    with(json!({"slots": slots, "args": args}))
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

fn fixtures() -> Vec<Fixture> {
    let word_over = "w".repeat(4097);
    let word_at = "w".repeat(4096);
    let many_values = (0..65).map(|n| n.to_string()).collect::<Vec<_>>();
    let slots_33 = (0..33)
        .map(|n| {
            (
                format!("s{n}"),
                json!({"type": "integer", "min": 0, "max": 1}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let args_33 = (0..33).map(|n| format!("{{s{n}}}")).collect::<Vec<_>>();
    let env_33 = (0..33)
        .map(|n| (format!("E{n}"), json!("v")))
        .collect::<serde_json::Map<_, _>>();
    let entries_65 = (0..65).map(|n| entry(&format!("e{n}"))).collect::<Vec<_>>();
    let unknown_field = "{\n  \"version\": 1,\n  \"cli\": [],\n  \"extra\": 1\n}".to_string();
    let valid_approvals = json!({
        "version": 1,
        "cli": [full_entry(), entry("plain")],
        "approvals": {"git-log": "f".repeat(64), "gone": HASH}
    })
    .to_string();
    vec![
        ok("empty settings", r#"{"version":1}"#.into(), 0),
        ok("every field, with approvals and an orphan", valid_approvals, 2),
        ok("a file with formatting and key order of its own", format!("{{\n \"cli\": [{}],\n \"version\": 1}}", file_entry_text()), 1),
        ok("a repeated map key keeps the last", r#"{"version":1,"cli":[{"label":"a","program":"/bin/a","env":{"K":"1","K":"2"}}]}"#.into(), 1),
        ok("the limits exactly", file(with(json!({
            "label": "l".repeat(64), "program": format!("/{}", "p".repeat(4095)),
            "args": vec![word_at.clone(); 64], "timeout_ms": 8000, "ttl_ms": 3_600_000,
        }))), 1),
        ok("32 slots", file(with(json!({
            "slots": (0..32).map(|n| (format!("s{n}"), json!({"type": "integer", "min": 0, "max": 1}))).collect::<serde_json::Map<_, _>>(),
            "args": (0..32).map(|n| format!("{{s{n}}}")).collect::<Vec<_>>(),
        }))), 1),
        ok("a stream entry", file(with(json!({"mode": "stream", "args": ["-f", "/var/log/x"]}))), 1),
        ok("an explicit run entry", file(with(json!({"mode": "run", "output": "json", "timeout_ms": 5000, "ttl_ms": 0}))), 1),
        ok("64 entries", json!({"version": 1, "cli": entries_65[..64]}).to_string(), 64),
        ok("a pattern with an alternation", file(slots_entry(json!({"p": {"type": "string", "pattern": "a|b"}}), json!(["{p}"]))), 1),
        ok("a brace that is no slot", file(with(json!({"args": ["{", "}", "{Bad}", "a{b"]}))), 1),
        ok("32 env variables", file(with(json!({"env": env_33.iter().take(32).map(|(k, v)| (k.clone(), v.clone())).collect::<serde_json::Map<_, _>>()}))), 1),
        refused("too large", format!("{{\"version\":1,\"pad\":\"{}\"}}", "x".repeat(1_048_576)), "too_large", "settings.json is 1048598 bytes; the limit is 1048576"),
        refused("not JSON", "{\"version\": 1,".into(), "json", "settings.json isn't valid JSON (line 1, column 14)"),
        refused("not an object", "[1]".into(), "version", "settings.json must be an object whose version is 1"),
        refused("version 2", r#"{"version":2}"#.into(), "version", "settings.json must be an object whose version is 1"),
        refused("no version", r#"{"cli":[]}"#.into(), "version", "settings.json must be an object whose version is 1"),
        refused("an unknown field at a line and column", unknown_field, "schema", "settings.json doesn't follow the schema at line 4, column 9: a field is unknown, missing or of the wrong type"),
        refused("a repeated struct field", r#"{"version":1,"version":1}"#.into(), "schema", "settings.json doesn't follow the schema at line 1, column 22: a field is unknown, missing or of the wrong type"),
        refused("a wrong type", r#"{"version":1,"cli":[{"label":"a","program":"/a","args":"x"}]}"#.into(), "schema", "settings.json doesn't follow the schema at line 1, column 58: a field is unknown, missing or of the wrong type"),
        refused("65 entries", json!({"version": 1, "cli": entries_65}).to_string(), "entry", "cli holds 65 entries; the limit is 64"),
        refused("an empty label", file(entry("")), "entry", "cli[0].label must be 1 to 64 bytes of a-z, 0-9 and -, starting with a letter or digit"),
        refused("an upper-case label", file(entry("Abc")), "entry", "cli[0].label must be 1 to 64 bytes of a-z, 0-9 and -, starting with a letter or digit"),
        refused("a hyphen-first label", file(entry("-a")), "entry", "cli[0].label must be 1 to 64 bytes of a-z, 0-9 and -, starting with a letter or digit"),
        refused("a label over 64 bytes", file(entry(&"l".repeat(65))), "entry", "cli[0].label must be 1 to 64 bytes of a-z, 0-9 and -, starting with a letter or digit"),
        refused("a duplicate label", json!({"version": 1, "cli": [entry("a"), entry("b"), entry("a")]}).to_string(), "entry", "cli[2].label repeats the label of cli[0]"),
        refused("a relative program", file(with(json!({"program": "bin/date"}))), "entry", "cli[0].program must be an absolute path of at most 4096 bytes with no NUL"),
        refused("a program over 4096 bytes", file(with(json!({"program": format!("/{}", "p".repeat(4096))}))), "entry", "cli[0].program must be an absolute path of at most 4096 bytes with no NUL"),
        refused("a program with NUL", file(with(json!({"program": "/bin/\u{0}date"}))), "entry", "cli[0].program must be an absolute path of at most 4096 bytes with no NUL"),
        refused("33 slots", file(with(json!({"slots": slots_33, "args": args_33}))), "entry", "cli[0].slots holds 33 slots; the limit is 32"),
        refused("a bad slot name", file(slots_entry(json!({"1x": {"type": "integer", "min": 0, "max": 1}}), json!(["{1x}"]))), "entry", "cli[0].slots has a name that isn't 1 to 32 bytes of a-z, 0-9 and _, starting with a letter"),
        refused("a slot name over 32 bytes", file(slots_entry(json!({"s".repeat(33): {"type": "integer", "min": 0, "max": 1}}), json!([]))), "entry", "cli[0].slots has a name that isn't 1 to 32 bytes of a-z, 0-9 and _, starting with a letter"),
        refused("an unknown slot type", file(slots_entry(json!({"s": {"type": "float"}}), json!(["{s}"]))), "entry", "cli[0].slots.s.type must be string, one_of or integer"),
        refused("a string slot with extra fields", file(slots_entry(json!({"s": {"type": "string", "pattern": "a", "min": 1}}), json!(["{s}"]))), "entry", "cli[0].slots.s: a string slot takes a pattern of 1 to 1024 bytes and nothing else"),
        refused("a string slot without a pattern", file(slots_entry(json!({"s": {"type": "string"}}), json!(["{s}"]))), "entry", "cli[0].slots.s: a string slot takes a pattern of 1 to 1024 bytes and nothing else"),
        refused("an empty pattern", file(slots_entry(json!({"s": {"type": "string", "pattern": ""}}), json!(["{s}"]))), "entry", "cli[0].slots.s: a string slot takes a pattern of 1 to 1024 bytes and nothing else"),
        refused("a pattern over 1024 bytes", file(slots_entry(json!({"s": {"type": "string", "pattern": "a".repeat(1025)}}), json!(["{s}"]))), "entry", "cli[0].slots.s: a string slot takes a pattern of 1 to 1024 bytes and nothing else"),
        refused("a pattern that doesn't compile", file(slots_entry(json!({"s": {"type": "string", "pattern": "("}}), json!(["{s}"]))), "entry", "cli[0].slots.s.pattern isn't a regular expression the daemon's regex engine accepts"),
        refused("a look-around pattern", file(slots_entry(json!({"s": {"type": "string", "pattern": "(?=a)a"}}), json!(["{s}"]))), "entry", "cli[0].slots.s.pattern isn't a regular expression the daemon's regex engine accepts"),
        refused("a pattern whose anchored form doesn't compile", file(slots_entry(json!({"s": {"type": "string", "pattern": "(?x)a # c"}}), json!(["{s}"]))), "entry", "cli[0].slots.s.pattern isn't a regular expression the daemon's regex engine accepts"),
        refused("a one_of with no values", file(slots_entry(json!({"s": {"type": "one_of", "values": []}}), json!(["{s}"]))), "entry", "cli[0].slots.s: a one_of slot takes 1 to 64 distinct values of at most 4096 bytes with no NUL, and nothing else"),
        refused("a one_of with 65 values", file(slots_entry(json!({"s": {"type": "one_of", "values": many_values}}), json!(["{s}"]))), "entry", "cli[0].slots.s: a one_of slot takes 1 to 64 distinct values of at most 4096 bytes with no NUL, and nothing else"),
        refused("a one_of with a repeat", file(slots_entry(json!({"s": {"type": "one_of", "values": ["x", "x"]}}), json!(["{s}"]))), "entry", "cli[0].slots.s: a one_of slot takes 1 to 64 distinct values of at most 4096 bytes with no NUL, and nothing else"),
        refused("a one_of value over 4096 bytes", file(slots_entry(json!({"s": {"type": "one_of", "values": [word_over.clone()]}}), json!(["{s}"]))), "entry", "cli[0].slots.s: a one_of slot takes 1 to 64 distinct values of at most 4096 bytes with no NUL, and nothing else"),
        refused("a one_of value with NUL", file(slots_entry(json!({"s": {"type": "one_of", "values": ["a\u{0}"]}}), json!(["{s}"]))), "entry", "cli[0].slots.s: a one_of slot takes 1 to 64 distinct values of at most 4096 bytes with no NUL, and nothing else"),
        refused("a one_of with a pattern", file(slots_entry(json!({"s": {"type": "one_of", "values": ["a"], "pattern": "a"}}), json!(["{s}"]))), "entry", "cli[0].slots.s: a one_of slot takes 1 to 64 distinct values of at most 4096 bytes with no NUL, and nothing else"),
        refused("an integer with min over max", file(slots_entry(json!({"s": {"type": "integer", "min": 2, "max": 1}}), json!(["{s}"]))), "entry", "cli[0].slots.s: an integer slot takes min and max, with min at most max, and nothing else"),
        refused("an integer without max", file(slots_entry(json!({"s": {"type": "integer", "min": 2}}), json!(["{s}"]))), "entry", "cli[0].slots.s: an integer slot takes min and max, with min at most max, and nothing else"),
        refused("65 args words", file(with(json!({"args": vec!["x"; 65]}))), "entry", "cli[0].args holds 65 words; the limit is 64"),
        refused("an args word over 4096 bytes", file(with(json!({"args": ["ok", word_over.clone()]}))), "entry", "cli[0].args[1] must be at most 4096 bytes with no NUL"),
        refused("an args word with NUL", file(with(json!({"args": ["a\u{0}"]}))), "entry", "cli[0].args[0] must be at most 4096 bytes with no NUL"),
        refused("an undeclared slot", file(with(json!({"args": ["x", "{nope}"]}))), "entry", "cli[0].args[1] names the slot nope, which slots doesn't declare"),
        refused("an embedded slot", file(slots_entry(json!({"s": {"type": "integer", "min": 0, "max": 1}}), json!(["--n={s}"]))), "entry", "cli[0].args[0] puts a slot inside a longer word; a slot must be a whole argument"),
        refused("an unused slot", file(slots_entry(json!({"s": {"type": "integer", "min": 0, "max": 1}}), json!([]))), "entry", "cli[0].slots.s is declared but args never uses it"),
        refused("33 env variables", file(with(json!({"env": env_33}))), "entry", "cli[0].env holds 33 variables; the limit is 32"),
        refused("an empty env name", file(with(json!({"env": {"": "v"}}))), "entry", "cli[0].env has a name that is empty, over 256 bytes, or holds = or NUL"),
        refused("an env name with =", file(with(json!({"env": {"A=B": "v"}}))), "entry", "cli[0].env has a name that is empty, over 256 bytes, or holds = or NUL"),
        refused("an env name over 256 bytes", file(with(json!({"env": {"E".repeat(257): "v"}}))), "entry", "cli[0].env has a name that is empty, over 256 bytes, or holds = or NUL"),
        refused("an env name with NUL", file(with(json!({"env": {"A\u{0}": "v"}}))), "entry", "cli[0].env has a name that is empty, over 256 bytes, or holds = or NUL"),
        refused("an env value over 4096 bytes", file(with(json!({"env": {"A": word_over}}))), "entry", "cli[0].env has a value over 4096 bytes or with NUL"),
        refused("an env value with NUL", file(with(json!({"env": {"A": "v\u{0}"}}))), "entry", "cli[0].env has a value over 4096 bytes or with NUL"),
        refused("a zero timeout", file(with(json!({"timeout_ms": 0}))), "entry", "cli[0].timeout_ms must be from 1 to 8000"),
        refused("a timeout over 8000", file(with(json!({"timeout_ms": 8001}))), "entry", "cli[0].timeout_ms must be from 1 to 8000"),
        refused("a ttl over an hour", file(with(json!({"ttl_ms": 3_600_001}))), "entry", "cli[0].ttl_ms must be from 0 to 3600000"),
        refused("a stream entry with output", file(with(json!({"mode": "stream", "output": "text"}))), "entry", "cli[0]: a stream entry takes no output, timeout_ms or ttl_ms"),
        refused("a stream entry with a timeout", file(with(json!({"mode": "stream", "timeout_ms": 5000}))), "entry", "cli[0]: a stream entry takes no output, timeout_ms or ttl_ms"),
        refused("a stream entry with a ttl", file(with(json!({"mode": "stream", "ttl_ms": 0}))), "entry", "cli[0]: a stream entry takes no output, timeout_ms or ttl_ms"),
        refused("an unknown mode", file(with(json!({"mode": "watch"}))), "schema", "settings.json doesn't follow the schema at line 1, column 35: a field is unknown, missing or of the wrong type"),
        refused("an upper-case approval hash", json!({"version": 1, "approvals": {"a": HASH.to_uppercase()}}).to_string(), "approvals", "an approval in approvals isn't 64 lowercase hex digits"),
        refused("a short approval hash", json!({"version": 1, "approvals": {"a": "abc"}}).to_string(), "approvals", "an approval in approvals isn't 64 lowercase hex digits"),
    ]
}

fn file_entry_text() -> String {
    format!("  {}  ", full_entry())
}

fn daemon_summary(text: &str) -> String {
    match model::parse_host_settings(text) {
        Ok(settings) => {
            let mut lines = Vec::new();
            for entry in settings.entries() {
                lines.push(format!(
                    "{} {} {} {}",
                    entry.label,
                    settings.state(entry).as_str(),
                    entry.definition_hash,
                    entry.canonical_json()
                ));
            }
            lines.push(format!("orphans {:?}", settings.orphans()));
            lines.join("\n")
        }
        Err(e) => format!("{}: {}", e.kind.as_str(), e.detail),
    }
}

fn cli_summary(text: &str) -> String {
    match settings::parse(text) {
        Ok(settings) => {
            let mut lines = Vec::new();
            for entry in settings.entries() {
                lines.push(format!(
                    "{} {} {} {}",
                    entry.label,
                    settings.state(entry).as_str(),
                    entry.definition_hash,
                    entry.canonical_json()
                ));
            }
            lines.push(format!("orphans {:?}", settings.orphans()));
            lines.join("\n")
        }
        Err(e) => format!("{}: {}", e.kind.as_str(), e.detail),
    }
}

#[test]
fn both_parsers_agree_on_every_fixture() {
    for fixture in fixtures() {
        let daemon = daemon_summary(&fixture.text);
        let cli = cli_summary(&fixture.text);
        assert_eq!(cli, daemon, "{}", fixture.name);
        match fixture.expect {
            Expect::Entries(n) => {
                let parsed = settings::parse(&fixture.text)
                    .unwrap_or_else(|e| panic!("{}: {e}", fixture.name));
                assert_eq!(parsed.entries().len(), n, "{}", fixture.name);
            }
            Expect::Refused(kind, detail) => {
                assert_eq!(cli, format!("{kind}: {detail}"), "{}", fixture.name)
            }
        }
    }
}

#[test]
fn the_fixtures_cover_each_state() {
    let text = fixtures()
        .into_iter()
        .find(|f| f.name == "every field, with approvals and an orphan")
        .unwrap()
        .text;
    let parsed = settings::parse(&text).unwrap();
    let states = parsed
        .entries()
        .iter()
        .map(|e| parsed.state(e).as_str())
        .collect::<Vec<_>>();
    assert_eq!(states, ["changed", "pending"]);
    assert_eq!(parsed.orphans(), ["gone"]);

    let hash = parsed.entries()[1].definition_hash.clone();
    let approved =
        json!({"version": 1, "cli": [entry("plain")], "approvals": {"plain": hash}}).to_string();
    assert_eq!(cli_summary(&approved), daemon_summary(&approved));
    let parsed = settings::parse(&approved).unwrap();
    assert_eq!(parsed.state(&parsed.entries()[0]).as_str(), "approved");
}

#[test]
fn both_write_the_same_canonical_json() {
    let canonical = concat!(
        r#"{"args":["log","--max-count","{count}","--grep","{pattern}","{kind}"],"#,
        r#""env":{"GIT_PAGER":"cat","TOKEN":"SECRET-155-KEY"},"label":"git-log","#,
        r#""output":"json","program":"/usr/bin/git","slots":{"count":{"max":50,"min":1,"type":"integer"},"#,
        r#""kind":{"type":"one_of","values":["oneline","full"]},"pattern":{"pattern":"[a-z]+","type":"string"}},"#,
        r#""timeout_ms":5000,"ttl_ms":0}"#
    );
    let bare = r#"{"args":[],"env":{},"label":"a","program":"/bin/date","slots":{}}"#;
    let hex = |text: &str| {
        Sha256::digest(text.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    for (text, pinned) in [(file(full_entry()), canonical), (file(entry("a")), bare)] {
        let daemon = model::parse_host_settings(&text).unwrap();
        let cli = settings::parse(&text).unwrap();
        assert_eq!(daemon.entries()[0].canonical_json(), pinned);
        assert_eq!(cli.entries()[0].canonical_json(), pinned);
        assert_eq!(daemon.entries()[0].definition_hash, hex(pinned));
        assert_eq!(cli.entries()[0].definition_hash, hex(pinned));
    }
}

#[test]
fn both_hash_mode_the_same_way() {
    let hex = |text: &str| {
        Sha256::digest(text.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let stream =
        r#"{"args":[],"env":{},"label":"a","mode":"stream","program":"/bin/date","slots":{}}"#;
    let run = r#"{"args":[],"env":{},"label":"a","mode":"run","program":"/bin/date","slots":{}}"#;
    let bare = r#"{"args":[],"env":{},"label":"a","program":"/bin/date","slots":{}}"#;
    for (mode, pinned) in [(Some("stream"), stream), (Some("run"), run), (None, bare)] {
        let text = file(match mode {
            Some(mode) => with(json!({"mode": mode})),
            None => entry("a"),
        });
        let daemon = model::parse_host_settings(&text).unwrap();
        let cli = settings::parse(&text).unwrap();
        assert_eq!(daemon.entries()[0].canonical_json(), pinned);
        assert_eq!(cli.entries()[0].canonical_json(), pinned);
        assert_eq!(daemon.entries()[0].definition_hash, hex(pinned));
        assert_eq!(cli.entries()[0].definition_hash, hex(pinned));
    }
}

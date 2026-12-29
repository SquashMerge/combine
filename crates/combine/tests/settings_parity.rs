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

fn pair(first: Value, second: Value) -> String {
    json!({"version": 1, "cli": [first, second]}).to_string()
}

fn with_label(label: &str, extra: Value) -> Value {
    let mut base = entry(label);
    for (key, value) in extra.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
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
        refused("a zero timeout", file(with(json!({"timeout_ms": 0}))), "entry", "cli[0].timeout_ms must be from 1 to 30000"),
        ok("the longest timeout", file(with(json!({"timeout_ms": 30_000}))), 1),
        refused("a timeout over 30000", file(with(json!({"timeout_ms": 30_001}))), "entry", "cli[0].timeout_ms must be from 1 to 30000"),
        refused("a ttl over an hour", file(with(json!({"ttl_ms": 3_600_001}))), "entry", "cli[0].ttl_ms must be from 0 to 3600000"),
        refused("a stream entry with output", file(with(json!({"mode": "stream", "output": "text"}))), "entry", "cli[0]: a stream entry takes no output, timeout_ms or ttl_ms"),
        refused("a stream entry with a timeout", file(with(json!({"mode": "stream", "timeout_ms": 5000}))), "entry", "cli[0]: a stream entry takes no output, timeout_ms or ttl_ms"),
        refused("a stream entry with a ttl", file(with(json!({"mode": "stream", "ttl_ms": 0}))), "entry", "cli[0]: a stream entry takes no output, timeout_ms or ttl_ms"),
        ok("a not_found entry and its check", pair(with(json!({"not_found": {"status": 1, "check": "b"}})), entry("b")), 2),
        ok("a not_found check earlier in the file", pair(entry("b"), with(json!({"not_found": {"status": 1, "check": "b"}}))), 2),
        ok("not_found status 255", pair(with(json!({"not_found": {"status": 255, "check": "b"}})), entry("b")), 2),
        refused("not_found status 0", pair(with(json!({"not_found": {"status": 0, "check": "b"}})), entry("b")), "entry", "cli[0].not_found.status must be from 1 to 255"),
        refused("not_found status 256", pair(with(json!({"not_found": {"status": 256, "check": "b"}})), entry("b")), "entry", "cli[0].not_found.status must be from 1 to 255"),
        refused("a stream entry with not_found", pair(with(json!({"mode": "stream", "not_found": {"status": 1, "check": "b"}})), entry("b")), "entry", "cli[0]: a stream entry takes no not_found"),
        refused("not_found naming itself", file(with(json!({"not_found": {"status": 1, "check": "a"}}))), "entry", "cli[0].not_found.check must name another run entry with no slots and no not_found"),
        refused("not_found naming no entry", file(with(json!({"not_found": {"status": 1, "check": "b"}}))), "entry", "cli[0].not_found.check must name another run entry with no slots and no not_found"),
        refused("not_found naming an entry with slots", pair(with(json!({"not_found": {"status": 1, "check": "b"}})), with_label("b", json!({"slots": {"s": {"type": "integer", "min": 0, "max": 1}}, "args": ["{s}"]}))), "entry", "cli[0].not_found.check must name another run entry with no slots and no not_found"),
        refused("not_found naming a stream entry", pair(with(json!({"not_found": {"status": 1, "check": "b"}})), with_label("b", json!({"mode": "stream"}))), "entry", "cli[0].not_found.check must name another run entry with no slots and no not_found"),
        refused("two entries naming each other", pair(with(json!({"not_found": {"status": 1, "check": "b"}})), with_label("b", json!({"not_found": {"status": 1, "check": "a"}}))), "entry", "cli[0].not_found.check must name another run entry with no slots and no not_found"),
        refused("an unknown field in not_found", pair(with(json!({"not_found": {"status": 1, "check": "b", "extra": 1}})), entry("b")), "schema", "settings.json doesn't follow the schema at line 1, column 53: a field is unknown, missing or of the wrong type"),
        refused("not_found without check", pair(with(json!({"not_found": {"status": 1}})), entry("b")), "schema", "settings.json doesn't follow the schema at line 1, column 45: a field is unknown, missing or of the wrong type"),
        refused("not_found as an array", pair(with(json!({"not_found": [1, "b"]})), entry("b")), "schema", "settings.json doesn't follow the schema at line 1, column 33: a field is unknown, missing or of the wrong type"),
        refused("a negative not_found status", pair(with(json!({"not_found": {"status": -1, "check": "b"}})), entry("b")), "schema", "settings.json doesn't follow the schema at line 1, column 57: a field is unknown, missing or of the wrong type"),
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

fn hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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
    for (text, pinned) in [(file(full_entry()), canonical), (file(entry("a")), bare)] {
        let daemon = model::parse_host_settings(&text).unwrap();
        let cli = settings::parse(&text).unwrap();
        assert_eq!(daemon.entries()[0].canonical_json(), pinned);
        assert_eq!(cli.entries()[0].canonical_json(), pinned);
        assert_eq!(daemon.entries()[0].definition_hash, hex(pinned));
        assert_eq!(cli.entries()[0].definition_hash, hex(pinned));
    }
}

/// Longer CLI timeouts change no definition of before: one that names none keeps its bytes, its
/// hash and its 8 seconds, and an MCP server's stay at 8 seconds.
#[test]
fn timeouts_keep_their_approvals() {
    let without = r#"{"args":[],"env":{},"label":"a","program":"/bin/date","slots":{}}"#;
    let with_eight =
        r#"{"args":[],"env":{},"label":"a","program":"/bin/date","slots":{},"timeout_ms":8000}"#;
    for (value, canonical, timeout) in [
        (with(json!({})), without, 8_000),
        (with(json!({"timeout_ms": 8000})), with_eight, 8_000),
    ] {
        let hash = hex(canonical);
        let text = json!({"version": 1, "cli": [value], "approvals": {"a": hash}}).to_string();
        let ours = settings::parse(&text).unwrap();
        let theirs = model::parse_host_settings(&text).unwrap();
        assert_eq!(ours.entries()[0].definition_hash, hash);
        assert_eq!(ours.entries()[0].timeout_ms_or_default(), timeout);
        assert_eq!(
            ours.state(&ours.entries()[0]).as_str(),
            theirs.state(&theirs.entries()[0]).as_str()
        );
        assert_eq!(theirs.state(&theirs.entries()[0]).as_str(), "approved");
        assert_eq!(theirs.entries()[0].timeout_ms_or_default(), timeout);
    }
    for mut server in [mcp_stdio("sample"), mcp_http()] {
        assert_mcp_parity(&mcp_file(server.clone()).to_string());
        server["timeout_ms"] = json!(8001);
        let text = mcp_file(server).to_string();
        let error = model::parse_host_settings(&text).unwrap_err();
        assert_eq!(
            error.detail,
            "mcp.servers[0].timeout_ms must be from 1 to 8000"
        );
        assert_mcp_refused(&text, "entry");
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

#[test]
fn both_hash_not_found_the_same_way() {
    let pinned = r#"{"args":[],"env":{},"label":"a","not_found":{"check":"b","status":1},"program":"/bin/date","slots":{}}"#;
    let hex = |text: &str| {
        Sha256::digest(text.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let text = pair(
        with(json!({"not_found": {"status": 1, "check": "b"}})),
        entry("b"),
    );
    let daemon = model::parse_host_settings(&text).unwrap();
    let cli = settings::parse(&text).unwrap();
    assert_eq!(daemon.entries()[0].canonical_json(), pinned);
    assert_eq!(cli.entries()[0].canonical_json(), pinned);
    assert_eq!(daemon.entries()[0].definition_hash, hex(pinned));
    assert_eq!(cli.entries()[0].definition_hash, hex(pinned));
}

fn mcp_stdio(label: &str) -> Value {
    json!({"label":label,"transport":"stdio","program":"/opt/mcp/server","cwd":"/workspace"})
}

fn mcp_file(server: Value) -> Value {
    json!({"version":1,"mcp":{"servers":[server]}})
}

#[test]
fn stale_mcp_approval_suppresses_tools() {
    let mut file = mcp_file(mcp_stdio("sample"));
    file["mcp"]["approvals"] = json!({"sample":{"hash":HASH,"tools":["issues.read"]}});
    let text = file.to_string();
    let cli = settings::parse(&text).unwrap();
    let daemon = model::parse_host_settings(&text).unwrap();
    let server = &cli.mcp().servers()[0];
    assert_eq!(cli.mcp().state(server).as_str(), "changed");
    assert!(
        cli.mcp().effective_tools(server).is_empty(),
        "stale tools must be ineffective"
    );
    let server = &daemon.mcp().servers()[0];
    assert_eq!(daemon.mcp().state(server).as_str(), "changed");
    assert!(
        daemon.mcp().effective_tools(server).is_empty(),
        "stale tools must be ineffective"
    );
}

fn mcp_http() -> Value {
    json!({"label":"sample","transport":"http","url":"https://example.test/mcp"})
}

fn assert_mcp_parity(text: &str) -> settings::Settings {
    let cli = settings::parse(text).unwrap();
    let daemon = model::parse_host_settings(text).unwrap();
    // Includes every normalized field, defaults, stored approvals, hashes and server order.
    assert_eq!(format!("{:?}", cli.mcp()), format!("{:?}", daemon.mcp()));
    assert_eq!(cli.mcp().orphans(), daemon.mcp().orphans());
    for (a, b) in cli.mcp().servers().iter().zip(daemon.mcp().servers()) {
        assert_eq!(a.canonical_json(), b.canonical_json());
        assert_eq!(a.transport().as_str(), b.transport().as_str());
        assert_eq!(cli.mcp().state(a).as_str(), daemon.mcp().state(b).as_str());
        assert_eq!(
            cli.mcp().effective_tools(a),
            daemon.mcp().effective_tools(b)
        );
    }
    assert_eq!(cli_summary(text), daemon_summary(text));
    cli
}

fn assert_mcp_refused(text: &str, kind: &str) {
    let cli = settings::parse(text).expect_err(text);
    let daemon = model::parse_host_settings(text).expect_err(text);
    assert_eq!(cli.kind.as_str(), kind, "{text}");
    assert_eq!(cli.kind.as_str(), daemon.kind.as_str(), "{text}");
    assert_eq!(cli.detail, daemon.detail, "{text}");
}

#[test]
fn mcp_canonical_bytes_and_hashes_are_golden() {
    let stdio = r#"{"args":[],"cwd":"/workspace","env":{},"label":"sample","program":"/opt/mcp/server","timeout_ms":8000,"transport":"stdio","ttl_ms":10000}"#;
    let http = r#"{"bearer_env":"MCP_API_KEY","label":"sample","timeout_ms":8000,"transport":"http","ttl_ms":10000,"url":"https://example.test/mcp"}"#;
    let no_bearer = r#"{"label":"sample","timeout_ms":8000,"transport":"http","ttl_ms":10000,"url":"https://example.test/mcp"}"#;
    let mut bearer = mcp_http();
    bearer["bearer_env"] = json!("MCP_API_KEY");
    for (server, bytes, hash) in [
        (
            mcp_stdio("sample"),
            stdio,
            "d9849aec32fa7930f69d2ad2a122d7b4fcad513896720a8632d2ef2dca601fe0",
        ),
        (
            bearer,
            http,
            "1a34bc2356b0a70737bc78e64b57e2c9fe7633789129f694aaa8a80f911d555a",
        ),
        (
            mcp_http(),
            no_bearer,
            "6d1d8c90385239ac9d746c496eee914801477afbe44085fdbb3fb73103f771d6",
        ),
    ] {
        let parsed = assert_mcp_parity(&mcp_file(server.clone()).to_string());
        let actual = &parsed.mcp().servers()[0];
        assert_eq!(actual.canonical_json(), bytes);
        assert_eq!(actual.definition_hash, hash);
        assert_eq!(actual.timeout_ms, 8000);
        assert_eq!(actual.ttl_ms, 10000);
        assert_eq!(parsed.mcp().state(actual).as_str(), "pending");
        assert!(parsed.mcp().effective_tools(actual).is_empty());
        assert_eq!(
            settings::McpServer::parse(&server.to_string()).unwrap(),
            *actual
        );
        assert_eq!(settings::McpServer::parse(bytes).unwrap(), *actual);
        let mut explicit = server;
        explicit["timeout_ms"] = json!(8000);
        explicit["ttl_ms"] = json!(10000);
        if actual.transport().as_str() == "stdio" {
            explicit["args"] = json!([]);
            explicit["env"] = json!({});
            assert_eq!(
                actual.launch,
                settings::McpLaunch::Stdio {
                    program: "/opt/mcp/server".into(),
                    cwd: "/workspace".into(),
                    args: vec![],
                    env: Default::default(),
                }
            );
        }
        let explicit = assert_mcp_parity(&mcp_file(explicit).to_string());
        assert_eq!(explicit.mcp().servers()[0], *actual);
    }
}

#[test]
fn mcp_defaults_mixed_settings_maps_and_orphans_agree() {
    for text in [
        r#"{"version":1}"#,
        r#"{"version":1,"mcp":{}}"#,
        r#"{"version":1,"mcp":{"servers":[]}}"#,
        r#"{"version":1,"mcp":{"approvals":{}}}"#,
        r#"{"version":1,"cli":[{"label":"sample","program":"/bin/date"}]}"#,
    ] {
        let parsed = assert_mcp_parity(text);
        assert!(parsed.mcp().servers().is_empty());
        assert!(parsed.mcp().approvals().is_empty());
    }
    let mut file = mcp_file(mcp_stdio("sample"));
    file["cli"] = json!([entry("sample")]);
    file["approvals"] = json!({"sample":HASH});
    file["mcp"]["servers"].as_array_mut().unwrap().push(json!({
        "label":"remote","transport":"http","url":"HTTPS://Example.test:443/%6dcp?b=2&a=1"
    }));
    file["mcp"]["approvals"] = json!({
        "z-gone":{"hash":HASH,"tools":["read"]},
        "a-gone":{"hash":HASH,"tools":[]}
    });
    let parsed = assert_mcp_parity(&file.to_string());
    assert_eq!(parsed.entries().len(), 1);
    assert_eq!(
        parsed
            .mcp()
            .servers()
            .iter()
            .map(|s| s.label.as_str())
            .collect::<Vec<_>>(),
        ["sample", "remote"]
    );
    assert_eq!(parsed.mcp().orphans(), ["a-gone", "z-gone"]);
    assert_eq!(
        parsed.mcp().server("sample"),
        Some(&parsed.mcp().servers()[0])
    );
    assert!(parsed.mcp().server("missing").is_none());
    assert_eq!(
        parsed.mcp().state(&parsed.mcp().servers()[0]).as_str(),
        "pending"
    );

    let text = format!(
        r#"{{"version":1,"mcp":{{"servers":[{{"label":"sample","transport":"stdio","program":"/opt/mcp/server","cwd":"/workspace","env":{{"Z":"first","a":"literal","Z":"last"}}}}],"approvals":{{"sample":{{"hash":"bad","tools":[]}},"sample":{{"hash":"{HASH}","tools":["a","Z","_","-",".","A"]}}}}}}}}"#
    );
    let parsed = assert_mcp_parity(&text);
    assert_eq!(
        parsed.mcp().approvals()["sample"].tools,
        ["-", ".", "A", "Z", "_", "a"]
    );
    match &parsed.mcp().servers()[0].launch {
        settings::McpLaunch::Stdio { env, .. } => {
            assert_eq!(env["Z"], "last");
            assert_eq!(env["a"], "literal");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn mcp_hashes_bind_literal_launch_data_but_not_approvals() {
    let mut base = mcp_stdio("sample");
    base["args"] = json!(["{slot}", "--literal=a b", "é"]);
    base["env"] = json!({"Z":"last","A":"first"});
    let parsed = assert_mcp_parity(&mcp_file(base.clone()).to_string());
    let original = &parsed.mcp().servers()[0];
    let reordered = r#"{"version":1,"mcp":{"servers":[{"env":{"A":"first","Z":"last"},"cwd":"/workspace","program":"/opt/mcp/server","transport":"stdio","label":"sample","args":["{slot}","--literal=a b","é"]}]}}"#;
    assert_eq!(assert_mcp_parity(reordered).mcp().servers()[0], *original);
    for (key, value) in [
        ("label", json!("other")),
        ("program", json!("/opt/mcp/other")),
        ("cwd", json!("/workspace/.")),
        ("args", json!(["é", "--literal=a b", "{slot}"])),
        ("env", json!({"Z":"changed","A":"first"})),
        ("env", json!({"OTHER":"last","A":"first"})),
        ("timeout_ms", json!(1)),
        ("ttl_ms", json!(0)),
    ] {
        let mut changed = base.clone();
        changed[key] = value;
        let changed = assert_mcp_parity(&mcp_file(changed).to_string());
        assert_ne!(
            changed.mcp().servers()[0].definition_hash,
            original.definition_hash,
            "{key}"
        );
    }
    let mut file = mcp_file(base);
    file["mcp"]["approvals"] = json!({
        "sample":{"hash":original.definition_hash,"tools":["z.read","A.read","a.read"]}
    });
    let approved = assert_mcp_parity(&file.to_string());
    let server = &approved.mcp().servers()[0];
    assert_eq!(server, original);
    assert_eq!(approved.mcp().state(server).as_str(), "approved");
    assert_eq!(
        approved.mcp().effective_tools(server),
        ["A.read", "a.read", "z.read"]
    );
    for (key, value) in [
        ("program", json!("/opt/mcp/other")),
        ("args", json!(["changed"])),
    ] {
        let mut changed = file.clone();
        changed["mcp"]["servers"][0][key] = value;
        let changed = assert_mcp_parity(&changed.to_string());
        let server = &changed.mcp().servers()[0];
        assert_eq!(changed.mcp().state(server).as_str(), "changed");
        assert!(changed.mcp().effective_tools(server).is_empty());
        assert_eq!(
            changed.mcp().approvals()["sample"].tools,
            ["A.read", "a.read", "z.read"]
        );
    }
    let mut no_approval = file;
    no_approval["mcp"]["approvals"] = json!({});
    let pending = assert_mcp_parity(&no_approval.to_string());
    assert_eq!(pending.mcp().servers()[0], *original);
    assert!(pending
        .mcp()
        .effective_tools(&pending.mcp().servers()[0])
        .is_empty());

    let base = mcp_http();
    let original = assert_mcp_parity(&mcp_file(base.clone()).to_string());
    for (key, value) in [
        ("url", json!("https://EXAMPLE.test/mcp")),
        ("url", json!("https://example.test/%6dcp")),
        ("bearer_env", json!("MCP_API_KEY")),
        ("timeout_ms", json!(1)),
        ("ttl_ms", json!(0)),
    ] {
        let mut changed = base.clone();
        changed[key] = value;
        let changed = assert_mcp_parity(&mcp_file(changed).to_string());
        assert_ne!(
            original.mcp().servers()[0].definition_hash,
            changed.mcp().servers()[0].definition_hash
        );
    }
}

#[test]
fn mcp_schema_is_strict_in_both_parsers() {
    for value in [Value::Null, json!([]), json!("wrong"), json!(false)] {
        assert_mcp_refused(&json!({"version":1,"mcp":value}).to_string(), "schema");
    }
    for key in ["servers", "approvals", "unknown"] {
        assert_mcp_refused(&json!({"version":1,"mcp":{key:null}}).to_string(), "schema");
    }
    for server in [mcp_stdio("sample"), mcp_http()] {
        for key in server.as_object().unwrap().keys() {
            let mut missing = server.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert_mcp_refused(&mcp_file(missing).to_string(), "schema");
        }
        for key in ["label", "transport", "timeout_ms", "ttl_ms"] {
            for value in [Value::Null, json!([]), json!(false), json!(-1), json!(1.5)] {
                let mut invalid = server.clone();
                invalid[key] = value;
                assert_mcp_refused(&mcp_file(invalid).to_string(), "schema");
            }
        }
        let mut unknown = server;
        unknown["unknown"] = json!(true);
        assert_mcp_refused(&mcp_file(unknown).to_string(), "schema");
    }
    for (base, fields) in [
        (
            mcp_stdio("sample"),
            vec![
                ("url", json!("https://example.test/mcp")),
                ("bearer_env", json!("TOKEN")),
            ],
        ),
        (
            mcp_http(),
            vec![
                ("program", json!("/opt/mcp/server")),
                ("args", json!([])),
                ("env", json!({})),
                ("cwd", json!("/workspace")),
            ],
        ),
    ] {
        for (field, value) in fields {
            let mut invalid = base.clone();
            invalid[field] = value;
            assert_mcp_refused(&mcp_file(invalid).to_string(), "schema");
        }
    }
    for (base, fields) in [
        (mcp_stdio("sample"), vec!["program", "cwd", "args", "env"]),
        (mcp_http(), vec!["url", "bearer_env"]),
    ] {
        for field in fields {
            let mut invalid = base.clone();
            invalid[field] = Value::Null;
            assert_mcp_refused(&mcp_file(invalid).to_string(), "schema");
        }
    }
    for transport in ["sse", "STDIO", "HTTP", "local", ""] {
        let mut invalid = mcp_stdio("sample");
        invalid["transport"] = json!(transport);
        assert_mcp_refused(&mcp_file(invalid).to_string(), "schema");
    }
    for approval in [
        Value::Null,
        json!([HASH, []]),
        json!({}),
        json!({"hash":HASH}),
        json!({"tools":[]}),
        json!({"hash":HASH,"tools":null}),
        json!({"hash":null,"tools":[]}),
        json!({"hash":HASH,"tools":[],"unknown":true}),
        json!({"hash":HASH,"tools":[1]}),
        json!({"hash":HASH,"tools":"read"}),
    ] {
        assert_mcp_refused(
            &json!({"version":1,"mcp":{"approvals":{"gone":approval}}}).to_string(),
            "schema",
        );
    }
    for text in [
        r#"{"version":1,"mcp":{},"mcp":{}}"#,
        r#"{"version":1,"mcp":{"servers":[],"servers":[]}}"#,
        r#"{"version":1,"mcp":{"approvals":{},"approvals":{}}}"#,
        r#"{"version":1,"mcp":{"servers":[{"transport":"stdio","transport":"stdio","label":"sample","program":"/opt/mcp/server","cwd":"/workspace"}]}}"#,
        r#"{"version":1,"mcp":{"servers":[{"transport":"stdio","label":"sample","label":"sample","program":"/opt/mcp/server","cwd":"/workspace"}]}}"#,
        r#"{"version":1,"mcp":{"servers":[{"transport":"http","label":"sample","url":"https://example.test","url":"https://example.test"}]}}"#,
    ] {
        assert_mcp_refused(text, "schema");
    }
    for field in ["hash", "tools"] {
        let text = format!(
            r#"{{"version":1,"mcp":{{"approvals":{{"gone":{{"hash":"{HASH}","tools":[],"{field}":null}}}}}}}}"#
        );
        assert_mcp_refused(&text, "schema");
    }
}

#[test]
fn mcp_labels_paths_urls_and_names_are_validated_without_io() {
    for label in [
        "".to_owned(),
        "-first".into(),
        "Upper".into(),
        "a_b".into(),
        "é".into(),
        "x".repeat(65),
    ] {
        assert_mcp_refused(&mcp_file(mcp_stdio(&label)).to_string(), "entry");
        assert_mcp_refused(
            &json!({"version":1,"mcp":{"approvals":{label:{"hash":HASH,"tools":[]}}}}).to_string(),
            "approvals",
        );
    }
    for key in ["program", "cwd"] {
        for path in ["", "relative/path", "~/server", "/bad\0path"] {
            let mut invalid = mcp_stdio("sample");
            invalid[key] = json!(path);
            assert_mcp_refused(&mcp_file(invalid).to_string(), "entry");
        }
    }
    for (key, value) in [
        ("args", json!(["bad\0arg"])),
        ("env", json!({"VALID":"bad\0value"})),
        ("timeout_ms", json!(0)),
        ("timeout_ms", json!(8001)),
        ("ttl_ms", json!(3_600_001)),
    ] {
        for mut invalid in [mcp_stdio("sample"), mcp_http()] {
            if invalid["transport"] == "http" && matches!(key, "args" | "env") {
                continue;
            }
            invalid[key] = value.clone();
            assert_mcp_refused(&mcp_file(invalid).to_string(), "entry");
        }
    }
    for name in [
        "".to_owned(),
        "1FIRST".into(),
        "A-B".into(),
        "A=B".into(),
        "é".into(),
        "A\0B".into(),
        "A".repeat(65),
    ] {
        let mut invalid = mcp_stdio("sample");
        invalid["env"] = json!({name.clone():"value"});
        assert_mcp_refused(&mcp_file(invalid).to_string(), "entry");
        let mut invalid = mcp_http();
        invalid["bearer_env"] = json!(name);
        assert_mcp_refused(&mcp_file(invalid).to_string(), "entry");
    }
    let mut invalid = mcp_http();
    invalid["bearer_env"] = json!("lowercase");
    assert_mcp_refused(&mcp_file(invalid).to_string(), "entry");
    for url in [
        "",
        "/relative",
        "http://example.test/mcp",
        "https:example.test/mcp",
        "https://",
        "https:///example.test",
        "https://user@example.test/mcp",
        "https://user:password@example.test",
        "https://@example.test",
        "https://example.test/#",
        "https://example.test/#fragment",
        "https://example.test/a b",
        " https://example.test",
        "https://example.test/\n",
        "https://example.test/\u{7f}",
        "https://example.test/\u{a0}",
    ] {
        let mut invalid = mcp_http();
        invalid["url"] = json!(url);
        assert_mcp_refused(&mcp_file(invalid).to_string(), "entry");
    }
    for url in [
        "https://example.test:8443/a?x=%20",
        "https://[::1]/mcp",
        "HTTPS://Example.test:443/%6dcp",
    ] {
        let mut server = mcp_http();
        server["url"] = json!(url);
        let parsed = assert_mcp_parity(&mcp_file(server).to_string());
        assert_eq!(
            serde_json::from_str::<Value>(&parsed.mcp().servers()[0].canonical_json()).unwrap()
                ["url"],
            url
        );
    }
    for hash in [
        "".to_owned(),
        "a".repeat(63),
        "a".repeat(65),
        "A".repeat(64),
        "g".repeat(64),
    ] {
        assert_mcp_refused(
            &json!({"version":1,"mcp":{"approvals":{"gone":{"hash":hash,"tools":[]}}}}).to_string(),
            "approvals",
        );
    }
    for tool in [
        "".to_owned(),
        "a/b".into(),
        "a b".into(),
        "é".into(),
        "a\0b".into(),
        "a".repeat(129),
    ] {
        assert_mcp_refused(
            &json!({"version":1,"mcp":{"approvals":{"gone":{"hash":HASH,"tools":[tool]}}}})
                .to_string(),
            "approvals",
        );
    }
    assert_mcp_refused(
        &json!({"version":1,"mcp":{"approvals":{"gone":{"hash":HASH,"tools":["read","read"]}}}})
            .to_string(),
        "approvals",
    );
    assert_mcp_refused(
        &json!({"version":1,"mcp":{"servers":[mcp_stdio("sample"),mcp_stdio("sample")]}})
            .to_string(),
        "entry",
    );
}

#[test]
fn mcp_exact_bounds_and_no_extra_cli_corpus_limits() {
    let mut server = mcp_stdio(&"a".repeat(64));
    server["program"] = json!(format!("/{}", "p".repeat(5000)));
    server["cwd"] = json!("/workspace/./named/../directory");
    server["args"] = json!(vec!["literal".repeat(700); 65]);
    server["env"] = json!((0..40)
        .map(|n| (format!("e_{n}"), "value"))
        .collect::<std::collections::BTreeMap<_, _>>());
    server["timeout_ms"] = json!(1);
    server["ttl_ms"] = json!(0);
    let parsed = assert_mcp_parity(&mcp_file(server.clone()).to_string());
    assert_eq!(parsed.mcp().servers()[0].timeout_ms, 1);
    assert_eq!(parsed.mcp().servers()[0].ttl_ms, 0);
    let canonical: Value =
        serde_json::from_str(&parsed.mcp().servers()[0].canonical_json()).unwrap();
    assert_eq!(canonical["cwd"], server["cwd"]);
    assert_eq!(canonical["args"], server["args"]);
    assert_eq!(canonical["env"], server["env"]);
    let tools = (0..64).map(|n| format!("Tool-{n:02}")).collect::<Vec<_>>();
    let mut servers = (0..16)
        .map(|n| mcp_stdio(&format!("server-{n}")))
        .collect::<Vec<_>>();
    let file = json!({"version":1,"mcp":{"servers":servers,"approvals":{
        "server-0":{"hash":HASH,"tools":tools},
        "gone":{"hash":HASH,"tools":["t".repeat(128),"Case","case"]}
    }}});
    let parsed = assert_mcp_parity(&file.to_string());
    assert_eq!(parsed.mcp().servers().len(), 16);
    assert_eq!(parsed.mcp().approvals()["server-0"].tools.len(), 64);
    servers.push(mcp_stdio("server-16"));
    assert_mcp_refused(
        &json!({"version":1,"mcp":{"servers":servers}}).to_string(),
        "entry",
    );
    assert_mcp_refused(
        &json!({"version":1,"mcp":{"approvals":{"gone":{
            "hash":HASH,"tools":(0..65).map(|n| format!("tool{n}")).collect::<Vec<_>>()
        }}}})
        .to_string(),
        "approvals",
    );
    for mut server in [mcp_stdio("sample"), mcp_http()] {
        server["timeout_ms"] = json!(8000);
        server["ttl_ms"] = json!(3_600_000);
        if server["transport"] == "http" {
            server["bearer_env"] = json!("A".repeat(64));
        } else {
            server["env"] = json!({"a".repeat(64):"value","_":"value"});
        }
        assert_mcp_parity(&mcp_file(server).to_string());
    }
}

#[test]
fn mcp_preserves_parser_failure_order_and_safe_diagnostics() {
    let mut file = mcp_file(mcp_stdio("sample"));
    file["mcp"]["servers"][0]["program"] = json!("REJECTED-PAYLOAD");
    file["mcp"]["approvals"] = json!({"gone":{"hash":"bad","tools":[]}});
    assert_mcp_refused(&file.to_string(), "entry");
    let error = settings::parse(&file.to_string()).unwrap_err();
    assert!(!error.detail.contains("REJECTED-PAYLOAD"));
    file["version"] = json!(2);
    file["mcp"] = Value::Null;
    assert_mcp_refused(&file.to_string(), "version");
    assert_mcp_refused(&format!("{}{}", file, " ".repeat(1_048_576)), "too_large");
    assert_mcp_refused(r#"{"version":1,"mcp":{}"#, "json");
    let mut file = mcp_file(mcp_stdio("sample"));
    file["cli"] = json!([{"label":"Bad","program":"/bin/date"}]);
    file["mcp"]["servers"][0]["program"] = json!("relative");
    let error = settings::parse(&file.to_string()).unwrap_err();
    assert!(error.detail.starts_with("cli[0].label"));
    assert_mcp_refused(&file.to_string(), "entry");
}

#[test]
fn mcp_http_approvals_are_bound_to_url_and_bearer_name() {
    let mut definition = mcp_http();
    definition["bearer_env"] = json!("MCP_API_KEY");
    let normalized = settings::McpServer::parse(&definition.to_string()).unwrap();
    let mut file = mcp_file(definition);
    file["mcp"]["approvals"] = json!({
        "sample":{"hash":normalized.definition_hash,"tools":["read"]}
    });
    let approved = assert_mcp_parity(&file.to_string());
    assert_eq!(
        approved.mcp().state(&approved.mcp().servers()[0]).as_str(),
        "approved"
    );
    assert_eq!(
        approved.mcp().effective_tools(&approved.mcp().servers()[0]),
        ["read"]
    );
    for (field, value) in [
        ("url", json!("https://example.test/changed")),
        ("bearer_env", json!("OTHER_API_KEY")),
    ] {
        let mut changed = file.clone();
        changed["mcp"]["servers"][0][field] = value;
        let changed = assert_mcp_parity(&changed.to_string());
        let server = &changed.mcp().servers()[0];
        assert_eq!(changed.mcp().state(server).as_str(), "changed");
        assert!(changed.mcp().effective_tools(server).is_empty());
        assert_eq!(changed.mcp().approvals()["sample"].tools, ["read"]);
    }
    file["mcp"]["servers"][0]
        .as_object_mut()
        .unwrap()
        .remove("bearer_env");
    let changed = assert_mcp_parity(&file.to_string());
    assert_eq!(
        changed.mcp().state(&changed.mcp().servers()[0]).as_str(),
        "changed"
    );
    assert!(changed
        .mcp()
        .effective_tools(&changed.mcp().servers()[0])
        .is_empty());
}

#[test]
fn proposed_mcp_validation_refuses_bad_selected_labels_and_launches() {
    for (mut server, field, value) in [
        (mcp_stdio("sample"), "label", json!("Invalid Source Name")),
        (mcp_stdio("sample"), "program", json!("relative")),
        (mcp_http(), "url", json!("http://example.test")),
    ] {
        server[field] = value;
        let error = settings::McpServer::parse(&server.to_string()).unwrap_err();
        assert_eq!(error.kind.as_str(), "entry");
    }
    assert_eq!(
        settings::McpServer::parse(&" ".repeat(1_048_577))
            .unwrap_err()
            .kind
            .as_str(),
        "too_large"
    );
    assert_eq!(
        settings::McpServer::parse("{}").unwrap_err().kind.as_str(),
        "schema"
    );
}

#[test]
fn actual_cli_and_mcp_writes_preserve_each_others_accepted_branches_and_parser_parity() {
    use combine_cli::approvals::{self, ApprovalsAction, Confirm, ConfirmError, McpAction};
    use combined::testing::ShortTempDir;
    struct Yes;
    impl Confirm for Yes {
        fn confirm(&mut self, _: &str) -> Result<bool, ConfirmError> {
            Ok(true)
        }
    }
    let dir = ShortTempDir::new();
    let path = dir.path().join("settings.json");
    let mut http = mcp_http();
    http["label"] = json!("remote");
    let original = json!({
        "version":1, "cli":[full_entry()],
        "approvals":{"cli-orphan":HASH},
        "mcp":{"servers":[mcp_stdio("sample"), http],
            "approvals":{"mcp-orphan":{"hash":HASH,"tools":["orphan.tool"]}}}
    });
    std::fs::write(&path, original.to_string()).unwrap();
    let mut previous = original;
    for action in [
        ApprovalsAction::Approve("git-log".into()),
        ApprovalsAction::Mcp(McpAction::Approve {
            name: "sample".into(),
            proposal: false,
            label: None,
            from: None,
            project: None,
        }),
        ApprovalsAction::Mcp(McpAction::ApproveTool {
            label: "sample".into(),
            tool: "issues.read".into(),
        }),
        ApprovalsAction::Revoke("git-log".into()),
        ApprovalsAction::Mcp(McpAction::RevokeTool {
            label: "sample".into(),
            tool: "issues.read".into(),
        }),
        ApprovalsAction::Mcp(McpAction::Revoke("sample".into())),
    ] {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(
            approvals::run(&action, &path, &mut Yes, &mut out, &mut err),
            0,
            "{action:?}: {}",
            String::from_utf8_lossy(&err)
        );
        let text = std::fs::read_to_string(&path).unwrap();
        let current: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(current["cli"], previous["cli"]);
        assert_eq!(current["mcp"]["servers"], previous["mcp"]["servers"]);
        if matches!(action, ApprovalsAction::Mcp(_)) {
            assert_eq!(current["approvals"], previous["approvals"]);
        } else if previous["mcp"]["approvals"].get("mcp-orphan").is_none() {
            assert_eq!(current["mcp"]["approvals"], previous["mcp"]["approvals"]);
        }
        assert!(current["approvals"].get("cli-orphan").is_none());
        assert!(current["mcp"]["approvals"].get("mcp-orphan").is_none());
        let parsed = assert_mcp_parity(&text);
        assert!(parsed.orphans().is_empty());
        assert!(parsed.mcp().orphans().is_empty());
        assert_eq!(cli_summary(&text), daemon_summary(&text));
        previous = current;
    }
}

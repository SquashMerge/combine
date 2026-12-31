//! The `combine` CLI repeats `combined`'s strict JSON parse, plugin.json checks, plugin hash,
//! trust.json parse and encoding, and the rules by which a plugin store folder can be run. Each
//! test here runs one input through both crates and requires the same answer, and pins what that
//! answer is.

use std::collections::BTreeMap;

use combine_cli::{
    event_trigger as cli_event, plugin_manifest as cli, strict_json as cli_json,
    trust_file as cli_trust,
};
use combined::model as daemon;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

type Outcome = Result<String, (String, String)>;

/// The files a fixture's loader may name: one that exists, and one that isn't text. Each of
/// `kinds` is a `kinds/<name>.json`.
fn files(manifest: &[u8], kinds: &[(String, Vec<u8>)]) -> Vec<(String, Vec<u8>)> {
    let mut files = vec![
        ("plugin.json".to_owned(), manifest.to_vec()),
        (
            "l.js".to_owned(),
            b"export default async () => [];".to_vec(),
        ),
        (
            "panels/issue-list/loader.js".to_owned(),
            b"export default async () => [];".to_vec(),
        ),
        ("bad.js".to_owned(), vec![0xff, 0xfe]),
        (
            "pages/board/index.html".to_owned(),
            b"<p>board</p>".to_vec(),
        ),
        ("pages/bare/app.js".to_owned(), b"1".to_vec()),
    ];
    for (name, bytes) in kinds {
        files.push((format!("kinds/{name}.json"), bytes.clone()));
    }
    files
}

/// The kind files the fixtures share, all valid: `list` and `prs` set a key, `detail` reads one,
/// `plain` has no selection and `clash` sets the key `list` sets with another schema.
const KINDS: [(&str, &str); 5] = [
    (
        "list",
        r#"{"version":1,"title":"Acme list","record":"combine/issue@1","selection":{"sets":"selected_issue","value":"/ref","schema":{"type":"object"}},"paging":{"mode":"snapshot","key":"/ref"},"view":{}}"#,
    ),
    (
        "prs",
        r#"{"version":1,"title":"Acme pull requests","record":"combine/pull_request@1","selection":{"sets":"selected_pr","value":"/ref","schema":{"type":"object"}},"paging":{"mode":"snapshot","key":"/ref"},"view":{}}"#,
    ),
    (
        "detail",
        r#"{"version":1,"title":"Issue detail","record":"combine/issue@1","selection":{"reads":"selected_issue"},"view":{}}"#,
    ),
    (
        "plain",
        r#"{"version":1,"title":"Plain","record":"combine/issue@1","view":{}}"#,
    ),
    (
        "clash",
        r#"{"version":1,"title":"Clash","record":"combine/issue@1","selection":{"sets":"selected_issue","value":"/ref","schema":{"type":"string"}},"view":{}}"#,
    ),
];

/// The shared kind files named in `names`, as a fixture carries them.
fn kind_set(names: &[&str]) -> Vec<(String, Vec<u8>)> {
    names
        .iter()
        .map(|name| {
            let (_, text) = KINDS.iter().find(|(kind, _)| kind == name).expect(name);
            ((*name).to_owned(), text.as_bytes().to_vec())
        })
        .collect()
}

/// The daemon's four phases, in its order.
fn daemon_outcome(bytes: &[u8], kinds: &[(String, Vec<u8>)]) -> Outcome {
    let files = files(bytes, kinds);
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    let fail = |e: daemon::ManifestError| (e.kind.as_str().to_owned(), e.detail);
    let manifest = daemon::parse_plugin_manifest(bytes).map_err(fail)?;
    combined::core::check_plugin(&manifest).map_err(fail)?;
    daemon::check_loader_files(&manifest, &refs).map_err(fail)?;
    combined::core::check_plugin_kinds(&manifest, &refs).map_err(fail)?;
    Ok(format!("{manifest:?}"))
}

fn cli_outcome(bytes: &[u8], kinds: &[(String, Vec<u8>)]) -> Outcome {
    let files = files(bytes, kinds);
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    let fail = |e: cli::ManifestError| (e.kind.as_str().to_owned(), e.detail);
    let manifest = cli::parse_plugin_manifest(bytes).map_err(fail)?;
    cli::check_plugin(&manifest).map_err(fail)?;
    cli::check_loader_files(&manifest, &refs).map_err(fail)?;
    combine_cli::kinds::check_kinds(&manifest, &refs).map_err(fail)?;
    Ok(format!("{manifest:?}"))
}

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

fn with(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    let mut value = base();
    edit(&mut value);
    value.to_string().into_bytes()
}

fn panel(value: &mut Value) -> &mut Value {
    &mut value["panels"]["issue-list"]
}

fn params(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    with(|v| edit(&mut v["panels"]["issue-list"]["params"]))
}

fn property(value: Value) -> Vec<u8> {
    with(|v| v["panels"]["issue-list"]["params"]["properties"]["limit"] = value)
}

/// A panel type of the given record type, with whatever descriptor keys `extra` adds.
fn descriptor(produces: &str, extra: Value) -> Vec<u8> {
    with(|v| {
        let p = panel(v);
        p.as_object_mut().unwrap().remove("paging");
        p["produces"] = json!(produces);
        for (key, value) in extra.as_object().unwrap() {
            p[key] = value.clone();
        }
    })
}

fn columns(n: usize) -> Value {
    json!((0..n)
        .map(|i| json!({ "id": format!("c{i}"), "label": "L", "type": "text" }))
        .collect::<Vec<_>>())
}

struct Row {
    what: &'static str,
    bytes: Vec<u8>,
    /// The kind files the plugin carries, by kind name; empty by default.
    kinds: Vec<(String, Vec<u8>)>,
    /// `None` for a manifest both crates accept; else the kind and detail both must give.
    refusal: Option<(&'static str, String)>,
}

fn ok(what: &'static str, bytes: Vec<u8>) -> Row {
    Row {
        what,
        bytes,
        kinds: Vec::new(),
        refusal: None,
    }
}

fn ok_k(what: &'static str, bytes: Vec<u8>, kinds: &[&str]) -> Row {
    Row {
        kinds: kind_set(kinds),
        ..ok(what, bytes)
    }
}

fn no(what: &'static str, bytes: Vec<u8>, kind: &'static str, detail: impl Into<String>) -> Row {
    Row {
        what,
        bytes,
        kinds: Vec::new(),
        refusal: Some((kind, detail.into())),
    }
}

fn no_k(
    what: &'static str,
    bytes: Vec<u8>,
    kinds: &[&str],
    kind: &'static str,
    detail: impl Into<String>,
) -> Row {
    Row {
        kinds: kind_set(kinds),
        ..no(what, bytes, kind, detail)
    }
}

/// A row whose kind files are the given bytes, by kind name.
fn no_kf(
    what: &'static str,
    bytes: Vec<u8>,
    kinds: Vec<(String, Vec<u8>)>,
    kind: &'static str,
    detail: impl Into<String>,
) -> Row {
    Row {
        kinds,
        ..no(what, bytes, kind, detail)
    }
}

/// The shared kind file `name`, then the files `extra` adds or replaces.
fn kind_files(names: &[&str], extra: &[(&str, &str)]) -> Vec<(String, Vec<u8>)> {
    let mut files = kind_set(names);
    for (name, text) in extra {
        files.retain(|(kept, _)| kept != name);
        files.push(((*name).to_owned(), text.as_bytes().to_vec()));
    }
    files
}

/// A plugin `acme` 1.0.0 that declares `kinds`, with the one panel type `mine` filling `list`
/// and following `reads`.
fn reading(kinds: &[&str], reads: &[&str]) -> Vec<u8> {
    kinds_with(|v| {
        v["kinds"] = json!(kinds);
        v["panels"] = json!({ "mine": {
            "title": "Mine", "kind": "acme@1/list", "loader": "l.js", "reads": reads } });
    })
}

/// A plugin `acme` 1.0.0 that declares `kinds` and a panel type that fills `list`.
fn declaring(kinds: &[&str]) -> Vec<u8> {
    kinds_with(|v| {
        v["kinds"] = json!(kinds);
        v["panels"] =
            json!({ "mine": { "title": "Mine", "kind": "acme@1/list", "loader": "l.js" } });
    })
}

/// One refused kind file for each class of `KindRefusal`, in a plugin whose `list` kind it is.
fn kind_file_rows() -> Vec<Row> {
    let too_large = format!(
        r#"{{"version":1,"title":"{}","record":"combine/issue@1","view":{{}}}}"#,
        "x".repeat(65_536)
    );
    let lookaround = r#"{"version":1,"title":"T","record":{"type":"object","properties":{"a":{"pattern":"(?=a)a"}}},"view":{}}"#;
    let strict_text = r#"{"version":1,"version":1}"#;
    let strict = daemon::parse_strict(strict_text.as_bytes()).unwrap_err();
    let refusals: Vec<(&'static str, String, String)> = vec![
        (
            "too large",
            too_large.clone(),
            format!(
                "the kind acme/list is {} bytes; a kind file holds at most 65536",
                too_large.len()
            ),
        ),
        (
            "not strict JSON",
            strict_text.to_owned(),
            format!("the kind acme/list isn't strict JSON: {strict}"),
        ),
        (
            "not an object",
            "[]".to_owned(),
            "the kind acme/list isn't a JSON object".to_owned(),
        ),
        (
            "an unknown member",
            r#"{"version":1,"zeta":1}"#.to_owned(),
            "the kind acme/list has /zeta, which a kind file doesn't take".to_owned(),
        ),
        (
            "a missing member",
            r#"{"version":1,"title":"T"}"#.to_owned(),
            "the kind acme/list needs /record".to_owned(),
        ),
        (
            "a wrong version",
            r#"{"version":2,"title":"T","record":"combine/issue@1","view":{}}"#.to_owned(),
            "the kind acme/list: /version must be 1".to_owned(),
        ),
        (
            "a wrong type",
            r#"{"version":1,"title":3,"record":"combine/issue@1","view":{}}"#.to_owned(),
            "the kind acme/list: /title must be a string".to_owned(),
        ),
        (
            "an unknown record type",
            r#"{"version":1,"title":"T","record":"combine/nope@1","view":{}}"#.to_owned(),
            "the kind acme/list: /record names no registry record type".to_owned(),
        ),
        (
            "a descriptor dependent record type",
            r#"{"version":1,"title":"T","record":"combine/row@1","view":{}}"#.to_owned(),
            "the kind acme/list names combine/row@1, which needs columns or x_axis that a kind can't declare in M4".to_owned(),
        ),
        (
            "a selection with only sets",
            r#"{"version":1,"title":"T","record":"combine/issue@1","selection":{"sets":"a_b"},"view":{}}"#.to_owned(),
            "the kind acme/list: /selection needs sets, value and schema together".to_owned(),
        ),
        (
            "a record schema with a lookaround pattern",
            lookaround.to_owned(),
            String::new(),
        ),
    ];
    let mut rows = Vec::new();
    for (what, text, detail) in refusals {
        let detail = if detail.is_empty() {
            let id = daemon::KindId::new("acme", "list").unwrap();
            let text = combined::core::parse_kind(id, 1, text.as_bytes())
                .unwrap_err()
                .to_string();
            assert!(
                text.starts_with("the kind acme/list: /record/properties/a"),
                "{text}"
            );
            text
        } else {
            detail
        };
        let files = kind_files(&["prs"], &[("list", text.as_str())]);
        rows.push(no_kf(
            what,
            declaring(&["list", "prs"]),
            files,
            "kind",
            detail,
        ));
    }
    rows
}

/// A plugin `acme` 1.0.0 that declares the kinds `list` and `prs`, with two panel types that
/// fill and follow kinds.
fn kinds_with(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    let mut value = json!({
        "version": 1, "name": "acme", "release": "1.0.0", "kinds": ["list", "prs"],
        "panels": {
            "mine": { "title": "Mine", "kind": "acme@1/list", "loader": "l.js" },
            "both": { "title": "Both", "kind": "acme@1/list", "loader": "l.js",
                "reads": ["acme@1/prs", "jira@2/detail"] }
        }
    });
    edit(&mut value);
    value.to_string().into_bytes()
}

fn mine(value: &mut Value) -> &mut Value {
    &mut value["panels"]["mine"]
}

fn raw(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

fn long(n: usize) -> String {
    "x".repeat(n)
}

/// The panel type `issue-list` as one that draws a page, changed by `edit`, beside the type `list`.
fn paged(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    with(|v| {
        *panel(v) = json!({ "title": "Issues", "page": "pages/board", "loader": "l.js" });
        v["panels"]["list"] =
            json!({ "title": "List", "produces": "combine/log@1", "loader": "l.js" });
        edit(v);
    })
}

/// A page type with one field set.
fn page_with(name: &str, value: Value) -> Vec<u8> {
    paged(|v| panel(v)[name] = value)
}

fn page_rows() -> Vec<Row> {
    let issue = "panels.issue-list";
    let mut rows = vec![
        ok("a page", paged(|_| {})),
        ok(
            "a page with everything it may have",
            paged(|v| {
                let p = panel(v);
                p["selects"] = json!(["a", "b", "c", "d"]);
                p["follows"] = json!(["a", "selected_issue"]);
                p["loads_for"] = json!(["selected_issue"]);
                p["without_pages"] = json!("list");
                p["refresh"] = json!({ "interval_secs": 60 });
                p["time_limit_secs"] = json!(20);
            }),
        ),
        ok(
            "a page that follows keys and refreshes on events",
            paged(|v| {
                let p = panel(v);
                p["follows"] = json!(["a"]);
                p["loads_for"] = json!([]);
                p["refresh"] = json!({ "on_event": [{ "topic": "terminal.*" }] });
            }),
        ),
        no(
            "a page that loads for keys and refreshes on events",
            paged(|v| {
                let p = panel(v);
                p["follows"] = json!(["a"]);
                p["loads_for"] = json!(["a"]);
                p["refresh"] = json!({ "on_event": [{ "topic": "terminal.*" }] });
            }),
            "panel",
            format!("{issue}: a panel type can't both load for selection keys and refresh on events"),
        ),
        no(
            "a loader in a page's folder",
            paged(|v| v["panels"]["list"]["loader"] = json!("pages/board/l.js")),
            "panel",
            format!("{issue}.page holds the loader of panels.list; a page's folder has only the page's files"),
        ),
        no_k(
            "a kind file in a page's folder",
            paged(|v| {
                v["kinds"] = json!(["list"]);
                panel(v)["page"] = json!("kinds");
            }),
            &["list"],
            "panel",
            format!("{issue}.page holds kinds/list.json; a page's folder has only the page's files"),
        ),
        no(
            "a page without index.html",
            page_with("page", json!("pages/bare")),
            "files",
            format!("{issue}.page has no index.html (pages/bare/index.html)"),
        ),
        no(
            "a page named as a record type",
            descriptor("combine/page@1", json!({})),
            "panel",
            format!("{issue}.produces must be one of combine/row@1, combine/issue@1, combine/pull_request@1, combine/check@1, combine/log@1, combine/series@1, combine/issue_detail@1, combine/pull_request_detail@1, combine/diff@1, combine/object@1"),
        ),
        no(
            "a key loaded for that isn't followed",
            paged(|v| {
                panel(v)["follows"] = json!(["a"]);
                panel(v)["loads_for"] = json!(["a", "b"]);
            }),
            "panel",
            format!("{issue}.loads_for[1] must be one of follows"),
        ),
        no(
            "a panel type without pages that is no string",
            page_with("without_pages", json!(1)),
            "panel",
            format!("{issue}.without_pages must be a string"),
        ),
    ];
    for (what, folder) in [
        ("a page as a list", json!(["pages/board"])),
        ("an empty page", json!("")),
        ("a page above the plugin", json!("../board")),
        ("a page with a slash at its end", json!("pages/board/")),
        ("a page in a dot folder", json!(".pages")),
    ] {
        rows.push(no(
            what,
            page_with("page", folder),
            "panel",
            format!("{issue}.page must be the relative path of a folder, by the rules for a loader's path"),
        ));
    }
    for (name, value) in [
        ("kind", json!("combine@1/issue-list")),
        ("produces", json!("combine/log@1")),
        ("min_minor", json!(0)),
        ("paging", json!({ "mode": "append", "key": "/key" })),
        ("columns", columns(1)),
        ("x_axis", json!("time")),
        ("y_axis", json!({ "min": 0, "max": 1 })),
        ("reads", json!(["combine@1/issue-list"])),
    ] {
        rows.push(no(
            "a field that can't go with page",
            page_with(name, value),
            "panel",
            format!("{issue}.{name} can't go with page: a panel type that draws its own page has no records"),
        ));
    }
    for name in ["selects", "follows", "loads_for", "without_pages"] {
        rows.push(no(
            "a page's field without page",
            with(|v| panel(v)[name] = json!([])),
            "panel",
            format!("{issue}.{name} goes only with page"),
        ));
    }
    for name in ["selects", "follows"] {
        for (what, keys) in [
            ("keys as a string", json!("a")),
            ("a key that is no string", json!(["a", 1])),
            ("five keys", json!(["a", "b", "c", "d", "e"])),
        ] {
            rows.push(no(
                what,
                page_with(name, keys),
                "panel",
                format!("{issue}.{name} must be a list of at most 4 selection keys"),
            ));
        }
        rows.push(no(
            "a key of the wrong form",
            page_with(name, json!(["a", "B-c"])),
            "panel",
            format!(
                "{issue}.{name}[1] must be 1 to 64 bytes of a-z, 0-9 and _, starting with a letter"
            ),
        ));
        rows.push(no(
            "a repeated key",
            page_with(name, json!(["a", "b", "a"])),
            "panel",
            format!("{issue}.{name}[2] repeats {name}[0]"),
        ));
    }
    for name in ["issue-list", "gone"] {
        rows.push(no(
            "a panel type without pages that isn't another one",
            page_with("without_pages", json!(name)),
            "panel",
            format!("{issue}.without_pages must name another panel type of this plugin that has no page"),
        ));
    }
    rows
}

fn mcp_capability_rows() -> Vec<Row> {
    let with_mcp = |mcp| with(|v| v["capabilities"]["mcp"] = mcp);
    let mixed = |count| {
        with_mcp(json!((0..count)
            .map(|i| format!("fixture/tool-{i}"))
            .collect::<Vec<_>>()))
    };
    let max_name = format!("9{}/{}", "-".repeat(63), "T".repeat(128));
    let mut rows = vec![
        ok("explicitly empty MCP capabilities", with_mcp(json!([]))),
        ok(
            "MCP names at both length limits and case-sensitive tools",
            with_mcp(json!([max_name, "0/.", "x/Read", "x/read"])),
        ),
        ok("64 CLI labels and MCP tools in all", mixed(62)),
        no(
            "65 CLI labels and MCP tools in all",
            mixed(63),
            "capabilities",
            "capabilities holds 65 CLI labels and MCP tools in all; the limit is 64",
        ),
        no(
            "an exact duplicate MCP name",
            with_mcp(json!(["s/read", "s/Read", "s/read"])),
            "capabilities",
            "capabilities.mcp[2] repeats capabilities.mcp[0]",
        ),
        no(
            "CLI parsing still wins when both lists are bad",
            with(|v| v["capabilities"] = json!({ "cli": ["-x"], "mcp": null })),
            "capabilities",
            "capabilities.cli[0] must be 1 to 64 bytes of a-z, 0-9 and -, starting with a letter or digit",
        ),
    ];
    for (what, value) in [
        ("null MCP list", Value::Null),
        ("MCP list as a string", json!("s/read")),
        ("MCP list as an object", json!({ "s": "read" })),
        ("non-string MCP tool", json!(["s/read", 1])),
    ] {
        rows.push(no(
            what,
            with_mcp(value),
            "capabilities",
            "capabilities.mcp must be a list of strings",
        ));
    }
    for (what, name) in [
        ("no separator", "s".to_owned()),
        ("more than one separator", "s/read/extra".to_owned()),
        ("empty server", "/read".to_owned()),
        ("empty tool", "s/".to_owned()),
        ("uppercase server", "S/read".to_owned()),
        ("server starting with a hyphen", "-s/read".to_owned()),
        ("server with an underscore", "s_1/read".to_owned()),
        ("server too long", format!("{}/read", long(65))),
        ("tool too long", format!("s/{}", long(129))),
        ("non-ASCII tool", "s/réad".to_owned()),
        ("tool with unsupported punctuation", "s/read:all".to_owned()),
        ("leading space is not trimmed", " s/read".to_owned()),
        ("trailing space is not trimmed", "s/read ".to_owned()),
    ] {
        rows.push(no(
            what,
            with_mcp(json!(["s/valid", name])),
            "capabilities",
            "capabilities.mcp[1] must be <server>/<tool>, with server [a-z0-9][a-z0-9-]{0,63} and tool [A-Za-z0-9_.-]{1,128}",
        ));
    }
    rows
}

fn rows() -> Vec<Row> {
    let issue = "panels.issue-list";
    let prop = "panels.issue-list.params.properties.limit";
    let p = "panels.issue-list.params";
    let produces_list = "combine/row@1, combine/issue@1, combine/pull_request@1, combine/check@1, combine/log@1, combine/series@1, combine/issue_detail@1, combine/pull_request_detail@1, combine/diff@1, combine/object@1";
    let subset = "has a keyword outside the parameter subset";
    let mut rows = vec![
        ok("the base manifest", with(|_| {})),
        ok(
            "a minimal manifest",
            raw(r#"{"version":1,"name":"a","release":"0.0.1","panels":{"p":{"title":"P","produces":"combine/log@1","loader":"l.js"}}}"#),
        ),
        ok(
            "every allowed keyword",
            with(|v| {
                let all = json!({
                    "s": { "type": "string", "title": "S", "description": "d", "enum": ["a", "b"], "const": "a",
                        "default": "a", "minLength": 0, "maxLength": 4096, "pattern": "a+", "format": "date-time",
                        "x-combine-setting": "jira.x" },
                    "u": { "type": "string", "format": "uri" },
                    "i": { "type": "integer", "minimum": -5, "maximum": 5, "enum": [1, 2] },
                    "n": { "type": "number", "minimum": 0.5, "maximum": 1.5, "default": 1.0 },
                    "b": { "type": "boolean", "default": true, "const": true }
                });
                v["panels"]["issue-list"]["params"]["properties"] = all;
                v["panels"]["issue-list"]["params"]["required"] = json!(["s"]);
            }),
        ),
        ok("a row with columns", descriptor("combine/row@1", json!({ "columns": columns(32), "paging": { "mode": "append", "key": "/key" } }))),
        ok("a series with an x axis", descriptor("combine/series@1", json!({ "x_axis": "category" }))),
        ok("a series with a value range", descriptor("combine/series@1", json!({ "x_axis": "time", "y_axis": { "min": -0.5, "max": 100 } }))),
        no("a null y_axis", descriptor("combine/series@1", json!({ "x_axis": "time", "y_axis": null })), "panel", format!("{issue}: y_axis must be an object with a number min and max")),
        no("a y_axis with one end", descriptor("combine/series@1", json!({ "x_axis": "time", "y_axis": { "min": 0 } })), "panel", format!("{issue}: y_axis must be an object with a number min and max")),
        no("a y_axis with another field", descriptor("combine/series@1", json!({ "x_axis": "time", "y_axis": { "min": 0, "max": 1, "step": 1 } })), "panel", format!("{issue}: y_axis must be an object with a number min and max")),
        no("a y_axis end that isn't a number", descriptor("combine/series@1", json!({ "x_axis": "time", "y_axis": { "min": "0", "max": 1 } })), "panel", format!("{issue}: y_axis must be an object with a number min and max")),
        no("a y_axis upside down", descriptor("combine/series@1", json!({ "x_axis": "time", "y_axis": { "min": 1, "max": 0 } })), "panel", format!("{issue}: y_axis is {{min, max}}: two numbers from -1e15 to 1e15, min below max and not almost the same")),
        no("a y_axis too large", descriptor("combine/series@1", json!({ "x_axis": "time", "y_axis": { "min": 0, "max": 2e15 } })), "panel", format!("{issue}: y_axis is {{min, max}}: two numbers from -1e15 to 1e15, min below max and not almost the same")),
        no("a y_axis on a row", descriptor("combine/row@1", json!({ "columns": columns(1), "y_axis": { "min": 0, "max": 1 } })), "panel", format!("{issue}: y_axis is only for combine/series@1")),
        no("x_axis before y_axis", descriptor("combine/series@1", json!({ "x_axis": "depth", "y_axis": { "min": 1, "max": 0 } })), "panel", format!("{issue}: x_axis is time or category")),
        ok("an issue detail", descriptor("combine/issue_detail@1", json!({}))),
        ok("a pull request detail", descriptor("combine/pull_request_detail@1", json!({}))),
        ok("a diff", descriptor("combine/diff@1", json!({}))),
        ok("an object", descriptor("combine/object@1", json!({}))),
        ok("a log", descriptor("combine/log@1", json!({}))),
        // Rows 1 and 2.
        no("too large", long(65_537).into_bytes(), "too_large", "plugin.json is 65537 bytes; the limit is 65536"),
        no("invalid JSON", raw("{\n  \"version\": }"), "json", "plugin.json isn't valid JSON (line 2, column 14)"),
        no(
            "a repeated key",
            raw("{\"version\":1,\n\"name\":\"a\",\"name\":\"b\"}"),
            "duplicate_key",
            "plugin.json repeats a key in one object (line 2, column 17)",
        ),
        no(
            "too deep",
            format!("{}1{}", "[".repeat(33), "]".repeat(33)).into_bytes(),
            "json",
            "plugin.json nests deeper than 32 levels",
        ),
        // Row 3 and 4.
        no("not an object", raw("[]"), "version", "plugin.json must be an object whose version is 1"),
        no("version 2", with(|v| v["version"] = json!(2)), "version", "plugin.json must be an object whose version is 1"),
        no("version 1.0", raw(r#"{"version":1.0}"#), "version", "plugin.json must be an object whose version is 1"),
        no("an extra field", with(|v| v["SECRET-156"] = json!(1)), "schema", "plugin.json has a field that isn't part of the manifest"),
        no("no name", with(|v| { v.as_object_mut().unwrap().remove("name"); }), "schema", "name is missing"),
        no("no release", with(|v| { v.as_object_mut().unwrap().remove("release"); }), "schema", "release is missing"),
        no("no panels", with(|v| { v.as_object_mut().unwrap().remove("panels"); }), "panel", "a plugin declares at least one panel type or kind"),
        no("name not a string", with(|v| v["name"] = json!(5)), "schema", "name must be a string"),
        no("description not a string", with(|v| v["description"] = json!(5)), "schema", "description must be a string"),
        no("capabilities not an object", with(|v| v["capabilities"] = json!([])), "schema", "capabilities must be an object"),
        no("panels not an object", with(|v| v["panels"] = json!([])), "schema", "panels must be an object"),
        // Row 5.
        no("a bad name", with(|v| v["name"] = json!("SECRET-156")), "plugin", "name must be 1 to 32 bytes of a-z, 0-9 and -, starting with a letter"),
        no("a long name", with(|v| v["name"] = json!(long(33))), "plugin", "name must be 1 to 32 bytes of a-z, 0-9 and -, starting with a letter"),
        no("a bad release", with(|v| v["release"] = json!("01.2.0")), "plugin", "release must be MAJOR.MINOR.PATCH, each a number of at most 9 digits without leading zeros"),
        no("a long release", with(|v| v["release"] = json!("1.2.1234567890")), "plugin", "release must be MAJOR.MINOR.PATCH, each a number of at most 9 digits without leading zeros"),
        no("a bad description", with(|v| v["description"] = json!("a\nb")), "plugin", "description must be a string of at most 1024 bytes with no control characters"),
        // Row 6.
        no("capabilities with another field", with(|v| v["capabilities"] = json!({ "net": [] })), "capabilities", "capabilities has a field other than cli or mcp"),
        no("cli not a list", with(|v| v["capabilities"] = json!({ "cli": "gh" })), "capabilities", "capabilities.cli must be a list of strings"),
        no("cli holds a number", with(|v| v["capabilities"] = json!({ "cli": [1] })), "capabilities", "capabilities.cli must be a list of strings"),
        no("65 labels", with(|v| v["capabilities"] = json!({ "cli": (0..65).map(|i| format!("c{i}")).collect::<Vec<_>>() })), "capabilities", "capabilities.cli holds 65 labels; the limit is 64"),
        no("a bad label", with(|v| v["capabilities"] = json!({ "cli": ["gh", "-x"] })), "capabilities", "capabilities.cli[1] must be 1 to 64 bytes of a-z, 0-9 and -, starting with a letter or digit"),
        no("a repeated label", with(|v| v["capabilities"] = json!({ "cli": ["gh", "x", "gh"] })), "capabilities", "capabilities.cli[2] repeats capabilities.cli[0]"),
        // Rows 7 and 8.
        no("no panel types", with(|v| v["panels"] = json!({})), "panel", "a plugin declares at least one panel type or kind"),
        no("17 panel types", with(|v| v["panels"] = json!((0..17).map(|i| (format!("t{i}"), json!({}))).collect::<serde_json::Map<_, _>>())), "panel", "panels holds 17 panel types; the limit is 16"),
        no("a bad panel type name", with(|v| v["panels"] = json!({ "Bad": {} })), "panel", "panels has a name that isn't 1 to 64 bytes of a-z, 0-9 and -, starting with a letter"),
        no("a panel type that isn't an object", with(|v| v["panels"]["issue-list"] = json!(1)), "panel", format!("{issue} must be an object")),
        no("a panel type with another field", with(|v| panel(v)["SECRET-156"] = json!(1)), "panel", format!("{issue} has a field that isn't part of a panel type")),
        no("no loader", with(|v| { panel(v).as_object_mut().unwrap().remove("loader"); }), "panel", format!("{issue}.loader is missing")),
        no("no title", with(|v| { panel(v).as_object_mut().unwrap().remove("title"); }), "panel", format!("{issue}.title is missing")),
        no("no produces", with(|v| { panel(v).as_object_mut().unwrap().remove("produces"); }), "panel", format!("{issue}.produces is missing")),
        // Row 9a, in the daemon's order: title, produces, min_minor, loader, refresh.
        no("an empty title", with(|v| panel(v)["title"] = json!("")), "panel", format!("{issue}.title must be 1 to 256 bytes with no control characters")),
        no("a produces that isn't a string", with(|v| panel(v)["produces"] = json!(3)), "panel", format!("{issue}.produces must be a string")),
        no("a negative min_minor", with(|v| panel(v)["min_minor"] = json!(-1)), "panel", format!("{issue}.min_minor must be an integer of at least 0")),
        no("a bad loader", with(|v| panel(v)["loader"] = json!("../x.js")), "panel", format!("{issue}.loader must be a relative path of 1 to 512 bytes and at most 8 segments of 1 to 128 bytes of A-Z, a-z, 0-9, _, . and -, none starting with .")),
        no("a refresh with another field", with(|v| panel(v)["refresh"] = json!({ "interval_secs": 120, "x": 1 })), "panel", format!("{issue}.refresh must be an object with interval_secs only or on_event only")),
        no("a refresh under 10", with(|v| panel(v)["refresh"] = json!({ "interval_secs": 9 })), "panel", format!("{issue}.refresh.interval_secs must be from 10 to 86400")),
        no("a refresh over a day", with(|v| panel(v)["refresh"] = json!({ "interval_secs": 86401 })), "panel", format!("{issue}.refresh.interval_secs must be from 10 to 86400")),
        ok("the shortest time limit", with(|v| panel(v)["time_limit_secs"] = json!(10))),
        ok("the longest time limit", with(|v| panel(v)["time_limit_secs"] = json!(30))),
        no("a time limit under 10", with(|v| panel(v)["time_limit_secs"] = json!(9)), "panel", format!("{issue}.time_limit_secs must be from 10 to 30")),
        no("a time limit over 30", with(|v| panel(v)["time_limit_secs"] = json!(31)), "panel", format!("{issue}.time_limit_secs must be from 10 to 30")),
        no("a time limit that isn't a whole number", with(|v| panel(v)["time_limit_secs"] = json!(12.5)), "panel", format!("{issue}.time_limit_secs must be from 10 to 30")),
        ok("an on_event refresh", with(|v| panel(v)["refresh"] = json!({ "on_event": [{ "topic": "terminal.*" }, { "topic": "agent/build", "schema": { "type": "object" } }] }))),
        no("an on_event refresh with 17 entries", with(|v| panel(v)["refresh"] = json!({ "on_event": (0..17).map(|i| json!({ "topic": format!("agent/t{i}"), "schema": { "type": "object" } })).collect::<Vec<_>>() })), "panel", format!("{issue}.refresh.on_event must be a list of 1 to 16 triggers")),
        no("an on_event agent topic without a schema", with(|v| panel(v)["refresh"] = json!({ "on_event": [{ "topic": "agent/build" }] })), "panel", format!("{issue}.refresh.on_event[0] listens to agent/ topics, so it must give the schema their payloads must pass")),
        no("an on_event built-in topic with a schema", with(|v| panel(v)["refresh"] = json!({ "on_event": [{ "topic": "terminal.*", "schema": { "type": "object" } }] })), "panel", format!("{issue}.refresh.on_event[0] listens to built-in topics, whose payloads are fixed, so it must not give a schema")),
        no("both refresh keys", with(|v| panel(v)["refresh"] = json!({ "interval_secs": 120, "on_event": [{ "topic": "terminal.*" }] })), "panel", format!("{issue}.refresh must be an object with interval_secs only or on_event only")),
        no("the reserved plugin name", with(|v| v["name"] = json!("combine")), "plugin", "name combine is reserved for Combine's built-in panel types"),
        no(
            "title, produces, min_minor and loader all wrong",
            with(|v| {
                panel(v)["title"] = json!("");
                panel(v)["produces"] = json!(3);
                panel(v)["min_minor"] = json!(-1);
                panel(v)["loader"] = json!("../x");
            }),
            "panel",
            format!("{issue}.title must be 1 to 256 bytes with no control characters"),
        ),
        no(
            "produces, min_minor and loader all wrong",
            with(|v| {
                panel(v)["produces"] = json!(3);
                panel(v)["min_minor"] = json!(-1);
                panel(v)["loader"] = json!("../x");
            }),
            "panel",
            format!("{issue}.produces must be a string"),
        ),
        no(
            "min_minor and loader wrong",
            with(|v| {
                panel(v)["min_minor"] = json!(-1);
                panel(v)["loader"] = json!("../x");
            }),
            "panel",
            format!("{issue}.min_minor must be an integer of at least 0"),
        ),
        // Row 11.
        no("params that isn't an object", with(|v| panel(v)["params"] = json!([])), "params", format!("{p} must be an object with type \"object\", additionalProperties false and properties")),
        no("additionalProperties true", params(|p| p["additionalProperties"] = json!(true)), "params", format!("{p} must be an object with type \"object\", additionalProperties false and properties")),
        no("additionalProperties missing", params(|p| { p.as_object_mut().unwrap().remove("additionalProperties"); }), "params", format!("{p} must be an object with type \"object\", additionalProperties false and properties")),
        no("a $ref", params(|p| p["$ref"] = json!("#/x")), "params", format!("{p} {subset}")),
        no("33 parameters", params(|p| p["properties"] = json!((0..33).map(|i| (format!("p{i}"), json!({ "type": "string" }))).collect::<serde_json::Map<_, _>>())), "params", format!("{p}.properties holds 33 parameters; the limit is 32")),
        no("a bad parameter name", params(|p| p["properties"]["Bad"] = json!({ "type": "string" })), "params", format!("{p}.properties has a name that isn't 1 to 64 bytes of a-z, 0-9 and _, starting with a letter")),
        no("required names an undeclared parameter", params(|p| p["required"] = json!(["nope"])), "params", format!("{p}.required must list distinct declared parameters")),
        no("required repeats", params(|p| p["required"] = json!(["limit", "limit"])), "params", format!("{p}.required must list distinct declared parameters")),
        no("required isn't a list", params(|p| p["required"] = json!("limit")), "params", format!("{p}.required must list distinct declared parameters")),
        no("an empty params title", params(|p| p["title"] = json!("")), "params", format!("{p}.title must be 1 to 256 bytes with no control characters")),
        no("a long params description", params(|p| p["description"] = json!(long(1025))), "params", format!("{p}.description must be a string of at most 1024 bytes with no control characters")),
        // Row 12.
        no("a property that isn't an object", property(json!(1)), "params", format!("{prop} must be an object")),
        no("a property keyword outside the subset", property(json!({ "type": "integer", "$ref": "x" })), "params", format!("{prop} {subset}")),
        no("a property type array", property(json!({ "type": "array" })), "params", format!("{prop}.type must be string, integer, number or boolean")),
        no("a property type list", property(json!({ "type": ["string", "null"] })), "params", format!("{prop}.type must be string, integer, number or boolean")),
        no("a property type object", property(json!({ "type": "object" })), "params", format!("{prop}.type must be string, integer, number or boolean")),
        no("a property type null", property(json!({ "type": "null" })), "params", format!("{prop}.type must be string, integer, number or boolean")),
        no("a pattern on an integer", property(json!({ "type": "integer", "pattern": "a" })), "params", format!("{prop}: minLength, maxLength, pattern and format apply only to a string")),
        no("a minimum on a string", property(json!({ "type": "string", "minimum": 1 })), "params", format!("{prop}: minimum and maximum apply only to an integer or a number")),
        no("a minimum on a boolean", property(json!({ "type": "boolean", "maximum": 1 })), "params", format!("{prop}: minimum and maximum apply only to an integer or a number")),
        no("minLength over maxLength", property(json!({ "type": "string", "minLength": 5, "maxLength": 2 })), "params", format!("{prop}.minLength and maxLength must be integers from 0 to 4096, minLength at most maxLength")),
        no("maxLength over 4096", property(json!({ "type": "string", "maxLength": 4097 })), "params", format!("{prop}.minLength and maxLength must be integers from 0 to 4096, minLength at most maxLength")),
        no("a fractional integer minimum", property(json!({ "type": "integer", "minimum": 1.5 })), "params", format!("{prop}.minimum and maximum must be numbers (integers for an integer), minimum at most maximum")),
        no("minimum over maximum", property(json!({ "type": "number", "minimum": 5, "maximum": 1 })), "params", format!("{prop}.minimum and maximum must be numbers (integers for an integer), minimum at most maximum")),
        no("a string minimum", property(json!({ "type": "number", "minimum": "1" })), "params", format!("{prop}.minimum and maximum must be numbers (integers for an integer), minimum at most maximum")),
        no("an empty pattern", property(json!({ "type": "string", "pattern": "" })), "params", format!("{prop}.pattern must be 1 to 1024 bytes")),
        no("a long pattern", property(json!({ "type": "string", "pattern": long(1025) })), "params", format!("{prop}.pattern must be 1 to 1024 bytes")),
        no("a lookahead", property(json!({ "type": "string", "pattern": "(?=x)" })), "params", format!("{prop}.pattern isn't a regular expression the daemon's regex engine accepts")),
        no("a backreference", property(json!({ "type": "string", "pattern": "(a)\\1" })), "params", format!("{prop}.pattern isn't a regular expression the daemon's regex engine accepts")),
        no("an unclosed group", property(json!({ "type": "string", "pattern": "(a" })), "params", format!("{prop}.pattern isn't a regular expression the daemon's regex engine accepts")),
        no("format email", property(json!({ "type": "string", "format": "email" })), "params", format!("{prop}.format must be date-time or uri")),
        no("an empty enum", property(json!({ "type": "string", "enum": [] })), "params", format!("{prop}.enum must hold 1 to 64 distinct strings, numbers or booleans")),
        no("a repeated enum value", property(json!({ "type": "string", "enum": ["a", "a"] })), "params", format!("{prop}.enum must hold 1 to 64 distinct strings, numbers or booleans")),
        no("a null enum value", property(json!({ "type": "string", "enum": [null] })), "params", format!("{prop}.enum must hold 1 to 64 distinct strings, numbers or booleans")),
        no("65 enum values", property(json!({ "type": "integer", "enum": (0..65).collect::<Vec<_>>() })), "params", format!("{prop}.enum must hold 1 to 64 distinct strings, numbers or booleans")),
        no("a list const", property(json!({ "type": "string", "const": [1] })), "params", format!("{prop}.const must be a string, number or boolean")),
        no("a null default", property(json!({ "type": "string", "default": null })), "params", format!("{prop}.default must be a string, number or boolean")),
        no("an empty property title", property(json!({ "type": "string", "title": "" })), "params", format!("{prop}.title must be 1 to 256 bytes with no control characters")),
        no("a bad property description", property(json!({ "type": "string", "description": "a\u{7}" })), "params", format!("{prop}.description must be a string of at most 1024 bytes with no control characters")),
        no("the combine namespace", property(json!({ "type": "string", "x-combine-setting": "combine.x" })), "params", format!("{prop}.x-combine-setting must be a space settings key outside the combine. namespace")),
        no("a malformed setting key", property(json!({ "type": "string", "x-combine-setting": "Jira.X" })), "params", format!("{prop}.x-combine-setting must be a space settings key outside the combine. namespace")),
        no("items", property(json!({ "type": "string", "items": {} })), "params", format!("{prop} {subset}")),
        no("minItems", property(json!({ "type": "string", "minItems": 1 })), "params", format!("{prop} {subset}")),
        no("maxItems", property(json!({ "type": "string", "maxItems": 1 })), "params", format!("{prop} {subset}")),
        no("oneOf", property(json!({ "type": "string", "oneOf": [] })), "params", format!("{prop} {subset}")),
        no("allOf", property(json!({ "type": "string", "allOf": [] })), "params", format!("{prop} {subset}")),
        no("not", property(json!({ "type": "string", "not": {} })), "params", format!("{prop} {subset}")),
        no("if", property(json!({ "type": "string", "if": {} })), "params", format!("{prop} {subset}")),
        no("patternProperties", property(json!({ "type": "string", "patternProperties": {} })), "params", format!("{prop} {subset}")),
        no("a nested object", params(|p| p["properties"]["limit"] = json!({ "type": "object", "properties": {} })), "params", format!("{prop} {subset}")),
        // Phase 2: produces, then min_minor, then the descriptor.
        no("an unknown produces", with(|v| panel(v)["produces"] = json!("combine/nope@1")), "panel", format!("{issue}.produces must be one of {produces_list}")),
        no("min_minor 1", with(|v| panel(v)["min_minor"] = json!(1)), "panel", format!("{issue}.min_minor is 1; this daemon ships minor 0 of combine/issue@1")),
        no("a row with no columns", descriptor("combine/row@1", json!({})), "panel", format!("{issue}: combine/row@1 needs columns: 1 to 32 of {{id, label, type}}")),
        no("a row with no columns and a paging", descriptor("combine/row@1", json!({ "paging": { "mode": "snapshot", "key": "/ref" } })), "panel", format!("{issue}: combine/row@1 needs columns: 1 to 32 of {{id, label, type}}")),
        no("paging on a series", descriptor("combine/series@1", json!({ "x_axis": "time", "paging": { "mode": "append", "key": "/key" } })), "panel", format!("{issue}: combine/log@1 and combine/series@1 take no paging")),
        no("paging on a log", descriptor("combine/log@1", json!({ "paging": { "mode": "append", "key": "/key" } })), "panel", format!("{issue}: combine/log@1 and combine/series@1 take no paging")),
        no("paging on an issue detail", descriptor("combine/issue_detail@1", json!({ "paging": { "mode": "append", "key": "/ref" } })), "panel", format!("{issue}: combine/issue_detail@1 takes no paging")),
        no("paging on a pull request detail", descriptor("combine/pull_request_detail@1", json!({ "paging": { "mode": "append", "key": "/ref" } })), "panel", format!("{issue}: combine/pull_request_detail@1 takes no paging")),
        no("paging on a diff before mode and key", descriptor("combine/diff@1", json!({ "paging": { "mode": "page", "key": "/path" } })), "panel", format!("{issue}: combine/diff@1 takes no paging")),
        no("paging on an object", descriptor("combine/object@1", json!({ "paging": { "mode": "append", "key": "/title" } })), "panel", format!("{issue}: combine/object@1 takes no paging")),
        no("columns on an object", descriptor("combine/object@1", json!({ "columns": columns(1) })), "panel", format!("{issue}: columns are only for combine/row@1")),
        no("x_axis on an object", descriptor("combine/object@1", json!({ "x_axis": "time" })), "panel", format!("{issue}: x_axis is only for combine/series@1")),
        no("x_axis before diff paging", descriptor("combine/diff@1", json!({ "x_axis": "time", "paging": { "mode": "append", "key": "/ref" } })), "panel", format!("{issue}: x_axis is only for combine/series@1")),
        no("/ref on a row", descriptor("combine/row@1", json!({ "columns": columns(1), "paging": { "mode": "snapshot", "key": "/ref" } })), "panel", format!("{issue}: paging key is /key for combine/row@1 and /ref for combine/issue@1, combine/pull_request@1 and combine/check@1")),
        no("/key on an issue", with(|v| panel(v)["paging"] = json!({ "mode": "snapshot", "key": "/key" })), "panel", format!("{issue}: paging key is /key for combine/row@1 and /ref for combine/issue@1, combine/pull_request@1 and combine/check@1")),
        no("a paging mode", with(|v| panel(v)["paging"] = json!({ "mode": "page", "key": "/ref" })), "panel", format!("{issue}: paging mode is append or snapshot")),
        no("a paging with another field", with(|v| panel(v)["paging"] = json!({ "mode": "append", "key": "/ref", "x": 1 })), "panel", format!("{issue}: paging must be an object with a string mode and key")),
        no("a paging that is a string", with(|v| panel(v)["paging"] = json!("append")), "panel", format!("{issue}: paging must be an object with a string mode and key")),
        no("a null paging", with(|v| panel(v)["paging"] = json!(null)), "panel", format!("{issue}: paging must be an object with a string mode and key")),
        no("a null columns", descriptor("combine/row@1", json!({ "columns": null })), "panel", format!("{issue}: columns must be a list of objects with a string id, label and type, and a boolean highlight if any")),
        no("columns that isn't a list", descriptor("combine/row@1", json!({ "columns": {} })), "panel", format!("{issue}: columns must be a list of objects with a string id, label and type, and a boolean highlight if any")),
        no("a column with another field", descriptor("combine/row@1", json!({ "columns": [{ "id": "a", "label": "A", "type": "text", "x": 1 }] })), "panel", format!("{issue}: columns must be a list of objects with a string id, label and type, and a boolean highlight if any")),
        ok("a column with highlight", descriptor("combine/row@1", json!({ "columns": [{ "id": "a", "label": "A", "type": "text", "highlight": true }] }))),
        ok("a column with highlight off", descriptor("combine/row@1", json!({ "columns": [{ "id": "a", "label": "A", "type": "text", "highlight": false }] }))),
        no("a highlight that isn't a boolean", descriptor("combine/row@1", json!({ "columns": [{ "id": "a", "label": "A", "type": "text", "highlight": 1 }] })), "panel", format!("{issue}: columns must be a list of objects with a string id, label and type, and a boolean highlight if any")),
        no("a null highlight", descriptor("combine/row@1", json!({ "columns": [{ "id": "a", "label": "A", "type": "text", "highlight": null }] })), "panel", format!("{issue}: columns must be a list of objects with a string id, label and type, and a boolean highlight if any")),
        no("a column with highlight and another field", descriptor("combine/row@1", json!({ "columns": [{ "id": "a", "label": "A", "type": "text", "highlight": true, "x": 1 }] })), "panel", format!("{issue}: columns must be a list of objects with a string id, label and type, and a boolean highlight if any")),
        no("highlight in place of the type", descriptor("combine/row@1", json!({ "columns": [{ "id": "a", "label": "A", "highlight": true }] })), "panel", format!("{issue}: columns must be a list of objects with a string id, label and type, and a boolean highlight if any")),
        no("a column id that isn't a string", descriptor("combine/row@1", json!({ "columns": [{ "id": 1, "label": "A", "type": "text" }] })), "panel", format!("{issue}: columns must be a list of objects with a string id, label and type, and a boolean highlight if any")),
        no("a null x_axis", descriptor("combine/series@1", json!({ "x_axis": null })), "panel", format!("{issue}: x_axis must be a string")),
        no("an x_axis that isn't a string", descriptor("combine/series@1", json!({ "x_axis": 1 })), "panel", format!("{issue}: x_axis must be a string")),
        no("columns on an issue", with(|v| panel(v)["columns"] = columns(1)), "panel", format!("{issue}: columns are only for combine/row@1")),
        no("no columns listed", descriptor("combine/row@1", json!({ "columns": [] })), "panel", format!("{issue}: columns holds 0 entries; combine/row@1 takes 1 to 32")),
        no("33 columns", descriptor("combine/row@1", json!({ "columns": columns(33) })), "panel", format!("{issue}: columns holds 33 entries; combine/row@1 takes 1 to 32")),
        no("a bad column id", descriptor("combine/row@1", json!({ "columns": [{ "id": "A", "label": "A", "type": "text" }] })), "panel", format!("{issue}: a column id is 1 to 64 bytes of a-z, 0-9 and _, starting with a letter")),
        no("a repeated column id", descriptor("combine/row@1", json!({ "columns": [{ "id": "a", "label": "A", "type": "text" }, { "id": "a", "label": "B", "type": "text" }] })), "panel", format!("{issue}: two columns share an id")),
        no("an empty column label", descriptor("combine/row@1", json!({ "columns": [{ "id": "a", "label": "", "type": "text" }] })), "panel", format!("{issue}: a column label is 1 to 512 bytes")),
        no("a long column label", descriptor("combine/row@1", json!({ "columns": [{ "id": "a", "label": long(513), "type": "text" }] })), "panel", format!("{issue}: a column label is 1 to 512 bytes")),
        no("a column label of escapes", descriptor("combine/row@1", json!({ "columns": [{ "id": "a", "label": "\u{1}".repeat(86), "type": "text" }] })), "panel", format!("{issue}: a column label is 1 to 512 bytes")),
        ok("a column label at 512", descriptor("combine/row@1", json!({ "columns": [{ "id": "a", "label": long(512), "type": "text" }] }))),
        no("a bad column type", descriptor("combine/row@1", json!({ "columns": [{ "id": "a", "label": "A", "type": "blob" }] })), "panel", format!("{issue}: a column type is text, number, time, url, state, user or tags")),
        no("a series with no x axis", descriptor("combine/series@1", json!({})), "panel", format!("{issue}: combine/series@1 needs x_axis: time or category")),
        no("an x axis on an issue", with(|v| panel(v)["x_axis"] = json!("time")), "panel", format!("{issue}: x_axis is only for combine/series@1")),
        no("a bad x axis", descriptor("combine/series@1", json!({ "x_axis": "depth" })), "panel", format!("{issue}: x_axis is time or category")),
        // The first of two rows wins inside the descriptor: columns, then x_axis, then paging.
        no("columns before x_axis", descriptor("combine/series@1", json!({ "columns": columns(1) })), "panel", format!("{issue}: columns are only for combine/row@1")),
        no("x_axis before paging", with(|v| { panel(v)["x_axis"] = json!("time"); panel(v)["paging"] = json!({ "mode": "page", "key": "/x" }); }), "panel", format!("{issue}: x_axis is only for combine/series@1")),
        // Kinds: phase 1, in the daemon's order.
        ok_k("kinds only", kinds_with(|v| { v.as_object_mut().unwrap().remove("panels"); }), &["list", "prs"]),
        ok_k("panel types that fill and follow kinds", kinds_with(|_| {}), &["list", "prs"]),
        ok_k("a reference to another major and plugin", kinds_with(|v| { mine(v)["kind"] = json!("acme@2/x"); mine(v)["reads"] = json!(["acme@2/y", "other@1/z"]); }), &["list", "prs"]),
        Row {
            kinds: (0..16).map(|i| (format!("k{i}"), KINDS[0].1.as_bytes().to_vec())).collect(),
            ..ok("16 kinds", kinds_with(|v| { v["kinds"] = json!((0..16).map(|i| format!("k{i}")).collect::<Vec<_>>()); v.as_object_mut().unwrap().remove("panels"); }))
        },
        ok_k("16 panel types", kinds_with(|v| v["panels"] = json!((0..16).map(|i| (format!("t{i}"), json!({ "title": "T", "kind": "acme@1/list", "loader": "l.js" }))).collect::<serde_json::Map<_, _>>())), &["list", "prs"]),
        no_k("kinds not a list", kinds_with(|v| v["kinds"] = json!({})), &[], "schema", "kinds must be a list"),
        no_k("a kind that isn't a string", kinds_with(|v| v["kinds"] = json!(["list", 1])), &[], "kind", "kinds must be a list of kind names"),
        no_k("17 kinds", kinds_with(|v| v["kinds"] = json!((0..17).map(|i| format!("k{i}")).collect::<Vec<_>>())), &[], "kind", "kinds holds 17 kinds; the limit is 16"),
        no_k("a kind name in capitals", kinds_with(|v| v["kinds"] = json!(["list", "A"])), &[], "kind", "kinds[1] must be 1 to 32 bytes of a-z, 0-9 and -, starting with a letter"),
        no_k("a kind name with a slash", kinds_with(|v| v["kinds"] = json!(["combine/x"])), &[], "kind", "kinds[0] must be 1 to 32 bytes of a-z, 0-9 and -, starting with a letter"),
        no_k("a repeated kind", kinds_with(|v| v["kinds"] = json!(["list", "prs", "list"])), &["list", "prs"], "kind", "kinds[2] repeats kinds[0]"),
        no_k("a plugin named combine with kinds", kinds_with(|v| v["name"] = json!("combine")), &["list", "prs"], "plugin", "name combine is reserved for Combine's built-in panel types"),
        no_k("neither panel types nor kinds", kinds_with(|v| { v["kinds"] = json!([]); v["panels"] = json!({}); }), &[], "panel", "a plugin declares at least one panel type or kind"),
        no_k("kinds empty and no panels", kinds_with(|v| { v["kinds"] = json!([]); v.as_object_mut().unwrap().remove("panels"); }), &[], "panel", "a plugin declares at least one panel type or kind"),
        // Kinds: the fields a kind panel type can't have, in the daemon's order.
        no_k("a kind with produces", kinds_with(|v| mine(v)["produces"] = json!("combine/issue@1")), &["list", "prs"], "panel", "panels.mine.produces can't go with kind: a panel type that fills a kind takes its record type and paging from the kind"),
        no_k("a kind with min_minor", kinds_with(|v| mine(v)["min_minor"] = json!(0)), &["list", "prs"], "panel", "panels.mine.min_minor can't go with kind: a panel type that fills a kind takes its record type and paging from the kind"),
        no_k("a kind with paging", kinds_with(|v| mine(v)["paging"] = json!({ "mode": "snapshot", "key": "/ref" })), &["list", "prs"], "panel", "panels.mine.paging can't go with kind: a panel type that fills a kind takes its record type and paging from the kind"),
        no_k("a kind with columns", kinds_with(|v| mine(v)["columns"] = columns(1)), &["list", "prs"], "panel", "panels.mine.columns can't go with kind: a panel type that fills a kind takes its record type and paging from the kind"),
        no_k("a kind with an x_axis", kinds_with(|v| mine(v)["x_axis"] = json!("time")), &["list", "prs"], "panel", "panels.mine.x_axis can't go with kind: a panel type that fills a kind takes its record type and paging from the kind"),
        no("reads without kind", with(|v| panel(v)["reads"] = json!(["acme@1/list"])), "panel", format!("{issue}.reads goes only with kind")),
        no("neither produces nor kind", with(|v| { panel(v).as_object_mut().unwrap().remove("produces"); }), "panel", format!("{issue}.produces is missing")),
        // Kinds: the grammar of kind and reads, in the daemon's order.
        no_k("a kind of combine/x", kinds_with(|v| mine(v)["kind"] = json!("combine/x")), &["list", "prs"], "panel", "panels.mine.kind must be a kind reference: <plugin>@<major>/<kind>"),
        no_k("a kind with a leading zero major", kinds_with(|v| mine(v)["kind"] = json!("acme@01/list")), &["list", "prs"], "panel", "panels.mine.kind must be a kind reference: <plugin>@<major>/<kind>"),
        no_k("a kind that is a number", kinds_with(|v| mine(v)["kind"] = json!(3)), &["list", "prs"], "panel", "panels.mine.kind must be a kind reference: <plugin>@<major>/<kind>"),
        no_k("an own kind that isn't declared", kinds_with(|v| mine(v)["kind"] = json!("acme@1/other")), &["list", "prs"], "panel", "panels.mine.kind names acme@1/other, which this plugin's kinds don't declare"),
        no_k("no reads listed", kinds_with(|v| mine(v)["reads"] = json!([])), &["list", "prs"], "panel", "panels.mine.reads must be a list of 1 to 4 kind references"),
        no_k("5 reads", kinds_with(|v| mine(v)["reads"] = json!(["a@1/a", "a@1/b", "a@1/c", "a@1/d", "a@1/e"])), &["list", "prs"], "panel", "panels.mine.reads must be a list of 1 to 4 kind references"),
        no_k("reads that isn't a list", kinds_with(|v| mine(v)["reads"] = json!("acme@1/prs")), &["list", "prs"], "panel", "panels.mine.reads must be a list of 1 to 4 kind references"),
        ok_k("4 reads", kinds_with(|v| mine(v)["reads"] = json!(["a@1/a", "a@1/b", "a@1/c", "a@1/d"])), &["list", "prs"]),
        no_k("a reads entry that isn't a reference", kinds_with(|v| mine(v)["reads"] = json!(["acme@1/prs", "x"])), &["list", "prs"], "panel", "panels.mine.reads[1] must be a kind reference: <plugin>@<major>/<kind>"),
        no_k("a repeated reads entry", kinds_with(|v| mine(v)["reads"] = json!(["jira@2/d", "jira@2/d"])), &["list", "prs"], "panel", "panels.mine.reads[1] repeats reads[0]"),
        no_k("an own reads entry that isn't declared", kinds_with(|v| mine(v)["reads"] = json!(["acme@1/nope"])), &["list", "prs"], "panel", "panels.mine.reads[0] names acme@1/nope, which this plugin's kinds don't declare"),
        no_k("reads with on_event", kinds_with(|v| { mine(v)["reads"] = json!(["jira@2/detail"]); mine(v)["refresh"] = json!({ "on_event": [{ "topic": "terminal.*" }] }); }), &["list", "prs"], "panel", "panels.mine: a panel type can't both follow selection keys and refresh on events in M4"),
        ok_k("a kind with a time limit", kinds_with(|v| mine(v)["time_limit_secs"] = json!(20)), &["list", "prs"]),
        ok_k("a kind with on_event and no reads", kinds_with(|v| mine(v)["refresh"] = json!({ "on_event": [{ "topic": "terminal.*" }] })), &["list", "prs"]),
        // Phase 3: a kind's file.
        no_k("a kind file that is missing", kinds_with(|_| {}), &["list"], "files", "kinds[1] names no file of the plugin (kinds/prs.json)"),
        // Phase 4: the kind files, then the plugin's own reads.
        ok_k("kinds that set different keys", declaring(&["list", "prs"]), &["list", "prs"]),
        Row { kinds: kind_files(&["list"], &[("twin", KINDS[0].1)]), ..ok("two kinds that set one key with one schema", declaring(&["list", "twin"])) },
        no_k("a key set with another schema", declaring(&["list", "clash"]), &["list", "clash"], "kind", "the kinds acme/list and acme/clash set selected_issue with different selection.schema"),
        no_k("an own read that sets no key", reading(&["list", "plain"], &["acme@1/plain"]), &["list", "plain"], "panel", "panels.mine.reads[0] names acme@1/plain, whose kind sets no key"),
        ok_k("an own read that sets a key", reading(&["list", "prs"], &["acme@1/prs"]), &["list", "prs"]),
        ok_k("an own read of another major sets no key", reading(&["list", "plain"], &["acme@2/plain"]), &["list", "plain"]),
        Row { kinds: kind_files(&["list", "prs"], &[("twin", KINDS[0].1)]), ..no("two own reads of one key", reading(&["list", "prs", "twin"], &["acme@1/prs", "acme@1/twin", "acme@1/list"]), "panel", "panels.mine.reads[2] names acme@1/list, which sets selected_issue as reads[1] does") },
        // Phase 3: the loader files.
        no("a loader that names no file", with(|v| panel(v)["loader"] = json!("nope.js")), "files", format!("{issue}.loader names no file of the plugin")),
        no("a loader that isn't UTF-8", with(|v| panel(v)["loader"] = json!("bad.js")), "files", format!("{issue}.loader isn't UTF-8 text")),
    ];
    // The order across rows: phase 1 before phase 2 before phase 3, by panel type in byte order.
    let two = |a: Value, b: Value| {
        with(|v| {
            v["panels"] = json!({ "a": a, "b": b });
        })
    };
    let good = json!({ "title": "T", "produces": "combine/log@1", "loader": "l.js" });
    let phase1 = json!({ "title": "", "produces": "combine/log@1", "loader": "l.js" });
    let phase2 = json!({ "title": "T", "produces": "combine/nope@1", "loader": "l.js" });
    let phase3 = json!({ "title": "T", "produces": "combine/log@1", "loader": "nope.js" });
    rows.push(no(
        "phase 1 in b beats phase 2 in a",
        two(phase2.clone(), phase1.clone()),
        "panel",
        "panels.b.title must be 1 to 256 bytes with no control characters",
    ));
    rows.push(no(
        "phase 2 in b beats phase 3 in a",
        two(phase3.clone(), phase2.clone()),
        "panel",
        format!("panels.b.produces must be one of {produces_list}"),
    ));
    rows.push(no(
        "phase 1 in b beats phase 3 in a",
        two(phase3.clone(), phase1.clone()),
        "panel",
        "panels.b.title must be 1 to 256 bytes with no control characters",
    ));
    rows.push(no(
        "phase 2 in a beats phase 2 in b",
        two(phase2.clone(), phase2.clone()),
        "panel",
        format!("panels.a.produces must be one of {produces_list}"),
    ));
    rows.push(no(
        "phase 3 in a",
        two(phase3, good.clone()),
        "files",
        "panels.a.loader names no file of the plugin",
    ));
    rows.push(no(
        "row 8 runs for every panel type before row 9a",
        two(
            json!({ "title": "", "produces": "x", "loader": "l.js" }),
            json!({ "title": "B" }),
        ),
        "panel",
        "panels.b.produces is missing",
    ));
    rows.push(no_k(
        "phase 1 kinds beat a phase 1 panel error",
        kinds_with(|v| {
            v["kinds"] = json!(["A"]);
            mine(v)["title"] = json!("");
        }),
        &[],
        "kind",
        "kinds[0] must be 1 to 32 bytes of a-z, 0-9 and -, starting with a letter",
    ));
    rows.push(no_k(
        "phase 1 panel error beats phase 3 kind file",
        kinds_with(|v| mine(v)["title"] = json!("")),
        &[],
        "panel",
        "panels.mine.title must be 1 to 256 bytes with no control characters",
    ));
    rows.push(no_k(
        "phase 2 beats phase 3 kind file",
        kinds_with(|v| {
            v["panels"]["both"] =
                json!({ "title": "T", "produces": "combine/nope@1", "loader": "l.js" });
        }),
        &[],
        "panel",
        format!("panels.both.produces must be one of {produces_list}"),
    ));
    rows.push(no_k(
        "phase 3 loader beats phase 3 kind file",
        kinds_with(|v| mine(v)["loader"] = json!("nope.js")),
        &[],
        "files",
        "panels.mine.loader names no file of the plugin",
    ));
    rows.extend(kind_file_rows());
    rows.extend(mcp_capability_rows());
    rows.extend(page_rows());
    rows.push(no_k(
        "phase 1 kinds beat phase 4",
        declaring(&["list", "clash", "A"]),
        &["list", "clash"],
        "kind",
        "kinds[2] must be 1 to 32 bytes of a-z, 0-9 and -, starting with a letter",
    ));
    rows.push(no_k(
        "phase 3 kind file beats phase 4",
        declaring(&["list", "clash", "prs"]),
        &["list", "clash"],
        "files",
        "kinds[2] names no file of the plugin (kinds/prs.json)",
    ));
    rows.push(no_kf(
        "phase 4 kind file beats phase 4 reads",
        reading(&["list", "plain"], &["acme@1/plain"]),
        kind_files(&["list"], &[("plain", "[]")]),
        "kind",
        "the kind acme/plain isn't a JSON object",
    ));
    rows.push(no_k(
        "phase 4 same key beats phase 4 reads",
        reading(&["list", "clash", "plain"], &["acme@1/plain"]),
        &["list", "clash", "plain"],
        "kind",
        "the kinds acme/list and acme/clash set selected_issue with different selection.schema",
    ));
    rows
}

#[test]
fn both_parsers_agree_on_every_manifest_fixture() {
    for row in rows() {
        let daemon = daemon_outcome(&row.bytes, &row.kinds);
        let cli = cli_outcome(&row.bytes, &row.kinds);
        assert_eq!(cli, daemon, "{}", row.what);
        match (&row.refusal, &cli) {
            (None, Ok(_)) => {}
            (Some((kind, detail)), Err((got_kind, got_detail))) => {
                assert_eq!(
                    (got_kind.as_str(), got_detail.as_str()),
                    (*kind, detail.as_str()),
                    "{}",
                    row.what
                );
                assert!(!got_detail.contains("SECRET-156"), "{}", row.what);
            }
            (expected, got) => panic!("{}: expected {expected:?}, got {got:?}", row.what),
        }
    }
}

#[test]
fn detail_associations_require_distinct_co_declared_kind_fills() {
    for (association, valid) in [
        (
            json!([{"source":"issue-list","targets":["popup","extra"]}]),
            true,
        ),
        (json!(null), false),
        (json!([]), false),
        (
            json!([{"source":"issue-list","targets":["popup"],"other":true}]),
            false,
        ),
        (
            json!([{"source":"issue-list","targets":["issue-list"]}]),
            false,
        ),
        (
            json!([{"source":"issue-list","targets":["popup","popup"]}]),
            false,
        ),
        (
            json!([{"source":"issue-list","targets":["other@1/popup"]}]),
            false,
        ),
        (
            json!([{"source":"issue-list","targets":["missing"]}]),
            false,
        ),
        (
            json!([{"source":"issue-list","targets":["popup"]},{"source":"issue-list","targets":["extra"]}]),
            false,
        ),
    ] {
        let bytes = with(|manifest| {
            manifest["detail_panels"] = association;
            manifest["panels"]["issue-list"] =
                json!({"title":"Issues","loader":"l.js","kind":"combine@1/issue-list"});
            for target in ["popup", "extra"] {
                manifest["panels"][target] =
                    json!({"title":"Detail","loader":"l.js","kind":"combine@1/issue-detail"});
            }
        });
        let cli = cli::parse_plugin_manifest(&bytes);
        let daemon = daemon::parse_plugin_manifest(&bytes);
        assert_eq!(cli.is_ok(), valid, "{cli:?}");
        assert_eq!(daemon.is_ok(), valid, "{daemon:?}");
        if valid {
            let cli = cli.unwrap().detail_panels;
            assert_eq!(cli, daemon.unwrap().detail_panels);
            assert_eq!(cli["issue-list"], ["popup", "extra"]);
        }
    }
}

#[test]
fn multi_error_fixtures_fail_first_on_the_same_row() {
    let multi = [
        "phase 1 in b beats phase 2 in a",
        "phase 2 in b beats phase 3 in a",
        "phase 1 in b beats phase 3 in a",
        "phase 2 in a beats phase 2 in b",
        "title, produces, min_minor and loader all wrong",
        "produces, min_minor and loader all wrong",
        "min_minor and loader wrong",
        "row 8 runs for every panel type before row 9a",
        "x_axis before paging",
        "columns before x_axis",
        "phase 1 kinds beat a phase 1 panel error",
        "phase 1 panel error beats phase 3 kind file",
        "phase 2 beats phase 3 kind file",
        "phase 3 loader beats phase 3 kind file",
        "phase 1 kinds beat phase 4",
        "phase 3 kind file beats phase 4",
        "phase 4 kind file beats phase 4 reads",
        "phase 4 same key beats phase 4 reads",
    ];
    let rows = rows();
    for what in multi {
        let row = rows.iter().find(|row| row.what == what).expect(what);
        let (kind, detail) = row.refusal.clone().expect(what);
        let expected = Err((kind.to_owned(), detail));
        assert_eq!(daemon_outcome(&row.bytes, &row.kinds), expected, "{what}");
        assert_eq!(cli_outcome(&row.bytes, &row.kinds), expected, "{what}");
    }
}

#[test]
fn a_manifest_parses_to_the_same_value_in_both() {
    let bytes = with(|_| {});
    let manifest = cli::parse_plugin_manifest(&bytes).unwrap();
    assert_eq!(manifest.name, "jira");
    assert_eq!(manifest.release.to_string(), "1.2.0");
    assert_eq!(manifest.capabilities, ["gh", "jira-search"]);
    assert!(manifest.mcp_capabilities.is_empty());
    assert_eq!(
        cli_outcome(&bytes, &[]).unwrap(),
        daemon_outcome(&bytes, &[]).unwrap()
    );
}

#[test]
fn both_compute_the_same_plugin_hash() {
    let loader: &[u8] = b"export default async () => [];";
    let manifest: &[u8] = br#"{"version":1}"#;
    let files = [("plugin.json", manifest), ("panels/a/loader.js", loader)];
    let text = format!(
        "{}  panels/a/loader.js\n{}  plugin.json\n",
        hex(loader),
        hex(manifest)
    );
    assert_eq!(daemon::file_list_text(&files), text);
    assert_eq!(cli::file_list_text(&files), text);
    assert_eq!(daemon::plugin_hash(&files), hex(text.as_bytes()));
    assert_eq!(cli::plugin_hash(&files), hex(text.as_bytes()));

    // Order, content, paths and file counts agree too.
    let many: Vec<(String, Vec<u8>)> = (0..40)
        .map(|n| {
            (
                format!("d{}/f{n}.js", n % 3),
                format!("body {n}").into_bytes(),
            )
        })
        .chain([("plugin.json".to_owned(), manifest.to_vec())])
        .collect();
    let refs: Vec<(&str, &[u8])> = many
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    let mut reversed = refs.clone();
    reversed.reverse();
    assert_eq!(cli::plugin_hash(&refs), daemon::plugin_hash(&refs));
    assert_eq!(cli::plugin_hash(&reversed), daemon::plugin_hash(&refs));
    assert_eq!(
        cli::file_list_text(&reversed),
        daemon::file_list_text(&refs)
    );
    assert_eq!(cli::plugin_hash(&[]), daemon::plugin_hash(&[]));
    assert_eq!(cli::sha256_hex(b"abc"), hex(b"abc"));
}

#[test]
fn both_parse_strict_json_alike() {
    let nest = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
    let inputs = [
        r#"{"a":[1,{"b":null}],"c":"d","e":1.5,"f":-2,"g":true}"#.to_owned(),
        r#"{"a":{"b":1,"b":2}}"#.to_owned(),
        "{\"a\":1,\n\"a\":2}".to_owned(),
        "{} x".to_owned(),
        "".to_owned(),
        "[1,]".to_owned(),
        "1e999".to_owned(),
        nest(32),
        nest(33),
        format!("{{\"a\":{}}}", nest(32)),
    ];
    for input in inputs {
        let daemon = daemon::parse_strict(input.as_bytes())
            .map(|value| value.to_value())
            .map_err(|e| (e.to_string(), format!("{e:?}")));
        let cli = cli_json::parse_strict(input.as_bytes())
            .map(|value| value.to_value())
            .map_err(|e| (e.to_string(), format!("{e:?}")));
        assert_eq!(cli, daemon, "{input}");
    }
    assert!(cli_json::parse_strict(nest(32).as_bytes()).is_ok());
    assert_eq!(
        cli_json::parse_strict(nest(33).as_bytes()),
        Err(cli_json::StrictJsonError::TooDeep)
    );
}

#[test]
fn both_grammars_agree() {
    let texts = [
        "",
        "a",
        "a-b",
        "A",
        "1a",
        "a_b",
        "a.b",
        "-a",
        "a-",
        "jira",
        "jira.project",
        "combine.x",
        "jira.",
        "jira._x",
        "Jira.x",
        ".x",
        "a/b",
        "a//b",
        "/a",
        "a/",
        ".a",
        "a/.b",
        "../a",
        "a b",
        "a\\b",
        "0",
        "0.0.0",
        "1.2.3",
        "01.2.3",
        "1.2",
        "1.2.3.4",
        "999999999.0.1",
        "9999999999.0.0",
        "+1.2.3",
        " 1.2.3",
        "x\u{e9}",
    ];
    let long_name = "a".repeat(33);
    let long_type = "a".repeat(65);
    let long_segment = "a".repeat(129);
    let deep = "a/".repeat(9);
    let deep_ok = format!("{}a", "a/".repeat(7));
    let long_key = format!("jira.{}", "y".repeat(96));
    let ok_key = format!("jira.{}", "y".repeat(95));
    for text in texts.iter().copied().chain([
        long_name.as_str(),
        long_type.as_str(),
        long_segment.as_str(),
        deep.as_str(),
        deep_ok.as_str(),
        long_key.as_str(),
        ok_key.as_str(),
    ]) {
        assert_eq!(
            cli::valid_plugin_name(text),
            daemon::valid_plugin_name(text),
            "{text:?}"
        );
        assert_eq!(
            cli::valid_panel_type(text),
            daemon::valid_panel_type(text),
            "{text:?}"
        );
        assert_eq!(
            cli::valid_param_name(text),
            daemon::valid_param_name(text),
            "{text:?}"
        );
        assert_eq!(
            cli::valid_cli_label(text),
            daemon::valid_cli_label(text),
            "{text:?}"
        );
        assert_eq!(
            cli::valid_plugin_path(text),
            daemon::valid_plugin_path(text),
            "{text:?}"
        );
        assert_eq!(
            cli::valid_plugin_segment(text),
            daemon::valid_plugin_segment(text),
            "{text:?}"
        );
        assert_eq!(
            cli::valid_settings_key(text),
            daemon::valid_settings_key(text),
            "{text:?}"
        );
        assert_eq!(
            cli::settings_key_shape(text),
            daemon::settings_key_shape(text),
            "{text:?}"
        );
        assert_eq!(
            cli::settings_key_reserved(text),
            daemon::settings_key_reserved(text),
            "{text:?}"
        );
        assert_eq!(
            cli::Release::parse(text).map(|r| (r.major, r.minor, r.patch, r.to_string())),
            daemon::Release::parse(text).map(|r| (r.major, r.minor, r.patch, r.to_string())),
            "{text:?}"
        );
    }
    let caps = [
        (
            cli::PLUGIN_MANIFEST_MAX_BYTES,
            daemon::PLUGIN_MANIFEST_MAX_BYTES,
        ),
        (cli::PLUGIN_FILES_MAX, daemon::PLUGIN_FILES_MAX),
        (cli::PLUGIN_FILE_MAX_BYTES, daemon::PLUGIN_FILE_MAX_BYTES),
        (cli::PLUGIN_BYTES_MAX, daemon::PLUGIN_BYTES_MAX),
        (cli::PAGE_FILE_MAX_BYTES, daemon::PAGE_FILE_MAX_BYTES),
        (cli::PAGE_BYTES_MAX, daemon::PAGE_BYTES_MAX),
        (cli::PLUGIN_READ_MAX_BYTES, daemon::PLUGIN_READ_MAX_BYTES),
        (cli::PLUGIN_PATH_MAX_BYTES, daemon::PLUGIN_PATH_MAX_BYTES),
        (cli::PLUGIN_DEPTH_MAX, daemon::PLUGIN_DEPTH_MAX),
        (cli::PANEL_TYPES_MAX, daemon::PANEL_TYPES_MAX),
        (cli::PARAMS_MAX, daemon::PARAMS_MAX),
        (cli::ENUM_MAX, daemon::ENUM_MAX),
        (
            cli::PARAM_PATTERN_MAX_BYTES,
            daemon::PARAM_PATTERN_MAX_BYTES,
        ),
        (cli::TITLE_MAX_BYTES, daemon::TITLE_MAX_BYTES),
        (cli::DESCRIPTION_MAX_BYTES, daemon::DESCRIPTION_MAX_BYTES),
        (cli::CAPABILITIES_MAX, daemon::CAPABILITIES_MAX),
        (cli::PARAM_STRING_MAX_BYTES, daemon::PARAM_STRING_MAX_BYTES),
        (cli_json::STRICT_DEPTH_MAX, daemon::STRICT_DEPTH_MAX),
        (cli_trust::TRUST_MAX_BYTES, daemon::TRUST_MAX_BYTES),
        (cli_trust::INSTALLS_MAX, daemon::INSTALLS_MAX),
        (
            cli_trust::APPROVALS_PER_ORIGIN_MAX,
            daemon::APPROVALS_PER_ORIGIN_MAX,
        ),
        (
            cli_trust::APPROVAL_SETTINGS_MAX,
            daemon::APPROVAL_SETTINGS_MAX,
        ),
        (
            cli_trust::TRUST_PATH_MAX_BYTES,
            daemon::TRUST_PATH_MAX_BYTES,
        ),
        (
            cli_trust::APPROVAL_PANEL_MAX_BYTES,
            daemon::APPROVAL_PANEL_MAX_BYTES,
        ),
        (cli_trust::POPUP_APPROVALS_MAX, daemon::POPUP_APPROVALS_MAX),
    ];
    for (cli_cap, daemon_cap) in caps {
        assert_eq!(cli_cap, daemon_cap);
    }
    assert_eq!(cli::INTERVAL_MIN_SECS, daemon::INTERVAL_MIN_SECS);
    assert_eq!(cli::INTERVAL_MAX_SECS, daemon::INTERVAL_MAX_SECS);
    assert_eq!(cli_trust::TRUST_VERSION, daemon::TRUST_VERSION);
    assert_eq!(
        cli::PLUGIN_MANIFEST_VERSION,
        daemon::PLUGIN_MANIFEST_VERSION
    );
}

fn h(n: u64) -> String {
    format!("{n:064x}")
}

fn install_json(scope: &str, name: &str, n: u64) -> Value {
    if scope == "project" {
        json!({ "scope": "project", "project": "/Users/u/proj", "name": name, "release": "1.2.0", "hash": h(n), "at_ms": n })
    } else {
        json!({ "scope": "host", "name": name, "release": "1.2.0", "hash": h(n), "at_ms": n })
    }
}

fn approval_json(n: u64, origin: &str) -> Value {
    json!({ "hash": h(n), "space": "/Users/u/proj", "panel": "issues", "origin": origin, "at_ms": n,
        "settings": { "jira.project": "PROJ", "jira.limit": 5, "jira.on": true } })
}

fn popups(hashes: &[u64]) -> Value {
    let one = |n: &u64| {
        json!({ "plugin": "github", "release": "2.5.0", "panel_type": "pr-detail",
            "hash": h(*n), "at_ms": n })
    };
    hashes.iter().map(one).collect()
}

fn trust(plugins: Vec<Value>, manifests: Vec<Value>) -> Vec<u8> {
    json!({ "version": 1, "plugins": plugins, "manifests": manifests })
        .to_string()
        .into_bytes()
}

fn trust_with(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    let mut value = json!({ "version": 1,
        "plugins": [install_json("host", "jira", 1), install_json("project", "jira", 2)],
        "manifests": [approval_json(3, "user"), approval_json(4, "agent")] });
    edit(&mut value);
    value.to_string().into_bytes()
}

fn trust_fixtures() -> Vec<(&'static str, Vec<u8>)> {
    let many = |scope: &str, n: u64| -> Vec<Value> {
        (0..n)
            .map(|i| install_json(scope, &format!("p{i}"), i + 10))
            .collect()
    };
    let repeated: Vec<Value> = (0..4_097).map(|n| approval_json(n + 100, "user")).collect();
    vec![
        ("a full file", trust_with(|_| {})),
        ("only a version", raw(r#"{"version":1}"#)),
        ("an empty file", trust(vec![], vec![])),
        ("too large", vec![b' '; daemon::TRUST_MAX_BYTES + 1]),
        ("invalid JSON", raw("{\n \"version\": }")),
        ("a repeated key", raw("{\"version\":1,\n\"version\":1}")),
        (
            "a repeated key deeper",
            raw(r#"{"version":1,"plugins":[{"scope":"host","scope":"host"}]}"#),
        ),
        (
            "too deep",
            format!("{}1{}", "[".repeat(33), "]".repeat(33)).into_bytes(),
        ),
        ("not an object", raw("[]")),
        ("version 2", raw(r#"{"version":2}"#)),
        ("an extra top field", trust_with(|v| v["x"] = json!(1))),
        (
            "plugins not a list",
            trust_with(|v| v["plugins"] = json!({})),
        ),
        (
            "manifests not a list",
            trust_with(|v| v["manifests"] = json!("x")),
        ),
        (
            "popup approvals",
            trust_with(|v| v["popups"] = popups(&[6, 5])),
        ),
        (
            "no popup approvals",
            trust_with(|v| v["popups"] = json!([])),
        ),
        (
            "popups that aren't a list",
            trust_with(|v| v["popups"] = json!({})),
        ),
        (
            "a repeated popup approval",
            trust_with(|v| v["popups"] = popups(&[5, 5])),
        ),
        (
            "1,025 popup approvals",
            trust_with(|v| v["popups"] = popups(&(0..1_025).collect::<Vec<_>>())),
        ),
        (
            "a popup approval with a space",
            trust_with(|v| {
                v["popups"] = popups(&[5]);
                v["popups"][0]["space"] = json!("/p");
            }),
        ),
        (
            "a popup approval without a type",
            trust_with(|v| {
                v["popups"] = popups(&[5]);
                v["popups"][0].as_object_mut().unwrap().remove("panel_type");
            }),
        ),
        (
            "a popup approval of a bad plugin name",
            trust_with(|v| {
                v["popups"] = popups(&[5]);
                v["popups"][0]["plugin"] = json!("GitHub");
            }),
        ),
        (
            "a popup approval of a bad type name",
            trust_with(|v| {
                v["popups"] = popups(&[5]);
                v["popups"][0]["panel_type"] = json!("a b");
            }),
        ),
        ("64 installs", trust(many("host", 64), vec![])),
        ("65 installs", trust(many("host", 65), vec![])),
        (
            "an install that isn't an object",
            trust_with(|v| v["plugins"][0] = json!(1)),
        ),
        (
            "an install with another field",
            trust_with(|v| v["plugins"][0]["x"] = json!(1)),
        ),
        (
            "an install without a hash",
            trust_with(|v| {
                v["plugins"][0].as_object_mut().unwrap().remove("hash");
            }),
        ),
        (
            "an install without a scope",
            trust_with(|v| {
                v["plugins"][0].as_object_mut().unwrap().remove("scope");
            }),
        ),
        (
            "a bad scope",
            trust_with(|v| v["plugins"][0]["scope"] = json!("user")),
        ),
        (
            "a host install with a project",
            trust_with(|v| v["plugins"][0]["project"] = json!("/p")),
        ),
        (
            "a project install without a project",
            trust_with(|v| {
                v["plugins"][1].as_object_mut().unwrap().remove("project");
            }),
        ),
        (
            "a relative project",
            trust_with(|v| v["plugins"][1]["project"] = json!("p")),
        ),
        (
            "a long project",
            trust_with(|v| v["plugins"][1]["project"] = json!(format!("/{}", "p".repeat(4_096)))),
        ),
        (
            "a NUL in a project",
            trust_with(|v| v["plugins"][1]["project"] = json!("/p\u{0}")),
        ),
        (
            "a bad plugin name",
            trust_with(|v| v["plugins"][0]["name"] = json!("Jira")),
        ),
        (
            "a bad release",
            trust_with(|v| v["plugins"][0]["release"] = json!("1.2")),
        ),
        (
            "a bad install hash",
            trust_with(|v| v["plugins"][0]["hash"] = json!("ABC")),
        ),
        (
            "an uppercase hash",
            trust_with(|v| v["plugins"][0]["hash"] = json!("A".repeat(64))),
        ),
        (
            "a bad at_ms",
            trust_with(|v| v["plugins"][0]["at_ms"] = json!(-1)),
        ),
        (
            "a fractional at_ms",
            trust_with(|v| v["plugins"][0]["at_ms"] = json!(1.5)),
        ),
        (
            "a repeated install",
            trust_with(|v| v["plugins"][1] = install_json("host", "jira", 9)),
        ),
        (
            "two projects with one name",
            trust_with(|v| {
                v["plugins"][1]["project"] = json!("/other");
                v["plugins"]
                    .as_array_mut()
                    .unwrap()
                    .push(install_json("project", "jira", 7));
            }),
        ),
        (
            "an approval that isn't an object",
            trust_with(|v| v["manifests"][0] = json!(1)),
        ),
        (
            "an approval with another field",
            trust_with(|v| v["manifests"][0]["x"] = json!(1)),
        ),
        (
            "an approval without a panel",
            trust_with(|v| {
                v["manifests"][0].as_object_mut().unwrap().remove("panel");
            }),
        ),
        (
            "a bad approval hash",
            trust_with(|v| v["manifests"][0]["hash"] = json!("x")),
        ),
        (
            "a relative space",
            trust_with(|v| v["manifests"][0]["space"] = json!("p")),
        ),
        (
            "an empty panel",
            trust_with(|v| v["manifests"][0]["panel"] = json!("")),
        ),
        (
            "a control panel",
            trust_with(|v| v["manifests"][0]["panel"] = json!("a\nb")),
        ),
        (
            "a long panel",
            trust_with(|v| v["manifests"][0]["panel"] = json!("p".repeat(256))),
        ),
        (
            "a bad origin",
            trust_with(|v| v["manifests"][0]["origin"] = json!("root")),
        ),
        (
            "a bad approval at_ms",
            trust_with(|v| v["manifests"][0]["at_ms"] = json!("1")),
        ),
        (
            "settings that isn't an object",
            trust_with(|v| v["manifests"][0]["settings"] = json!([])),
        ),
        (
            "33 settings",
            trust_with(|v| {
                v["manifests"][0]["settings"] = json!((0..33)
                    .map(|i| (format!("jira.k{i}"), json!(1)))
                    .collect::<serde_json::Map<_, _>>())
            }),
        ),
        (
            "a bad settings key",
            trust_with(|v| v["manifests"][0]["settings"] = json!({ "Jira.x": 1 })),
        ),
        (
            "a reserved settings key",
            trust_with(|v| v["manifests"][0]["settings"] = json!({ "combine.x": 1 })),
        ),
        (
            "a list settings value",
            trust_with(|v| v["manifests"][0]["settings"] = json!({ "jira.x": [1] })),
        ),
        (
            "a null settings value",
            trust_with(|v| v["manifests"][0]["settings"] = json!({ "jira.x": null })),
        ),
        (
            "a repeated approval",
            trust_with(|v| v["manifests"][1]["hash"] = v["manifests"][0]["hash"].clone()),
        ),
        (
            "4096 user approvals",
            trust(vec![], repeated[..4_096].to_vec()),
        ),
        ("4097 user approvals", trust(vec![], repeated)),
        (
            "approvals without settings",
            trust(
                vec![],
                vec![
                    json!({ "hash": h(5), "space": "/s", "panel": "p", "origin": "user", "at_ms": 1 }),
                ],
            ),
        ),
    ]
}

fn daemon_trust(bytes: &[u8]) -> Result<(String, String), (String, String)> {
    daemon::parse_trust_file(bytes)
        .map(|file| (format!("{file:?}"), file.encode()))
        .map_err(|e| (e.kind.as_str().to_owned(), e.detail))
}

fn cli_trust_parse(bytes: &[u8]) -> Result<(String, String), (String, String)> {
    cli_trust::parse_trust_file(bytes)
        .map(|file| (format!("{file:?}"), file.encode()))
        .map_err(|e| (e.kind.as_str().to_owned(), e.detail))
}

#[test]
fn both_parse_trust_json_alike() {
    let mut refused = 0;
    for (what, bytes) in trust_fixtures() {
        let daemon = daemon_trust(&bytes);
        let cli = cli_trust_parse(&bytes);
        assert_eq!(cli, daemon, "{what}");
        refused += usize::from(cli.is_err());
    }
    assert!(refused > 40, "the fixtures are meant to refuse most rows");

    let expected = [
        (
            "too large",
            (
                "too_large",
                format!(
                    "trust.json is {} bytes; the limit is {}",
                    daemon::TRUST_MAX_BYTES + 1,
                    daemon::TRUST_MAX_BYTES
                ),
            ),
        ),
        (
            "65 installs",
            (
                "install",
                "plugins holds 65 installs; the limit is 64".to_owned(),
            ),
        ),
        (
            "too deep",
            ("json", "trust.json nests deeper than 32 levels".to_owned()),
        ),
        (
            "a repeated key",
            (
                "duplicate_key",
                "trust.json repeats a key in one object (line 2, column 9)".to_owned(),
            ),
        ),
        (
            "a repeated install",
            ("install", "plugins[1] repeats plugins[0]".to_owned()),
        ),
        (
            "4097 user approvals",
            (
                "approval",
                "manifests holds more than 4096 user records".to_owned(),
            ),
        ),
        (
            "a reserved settings key",
            (
                "approval",
                "manifests[0].settings has a key that isn't a settings key".to_owned(),
            ),
        ),
        (
            "version 2",
            (
                "version",
                "trust.json must be an object whose version is 1".to_owned(),
            ),
        ),
    ];
    let fixtures = trust_fixtures();
    for (what, (kind, detail)) in expected {
        let bytes = &fixtures.iter().find(|(name, _)| *name == what).unwrap().1;
        assert_eq!(
            cli_trust_parse(bytes),
            Err((kind.to_owned(), detail)),
            "{what}"
        );
    }
}

/// An install: its project (none for the host), name, release and a number for hash and time.
type InstallSpec = (Option<&'static str>, &'static str, &'static str, u64);

/// An approval: a number for the hash, whether a user made it, its time and its settings.
type ApprovalSpec = (u64, bool, u64, Vec<(&'static str, Value)>);

/// A file built the same way in both crates: installs, then approvals.
struct Spec {
    installs: Vec<InstallSpec>,
    approvals: Vec<ApprovalSpec>,
}

fn spec() -> Spec {
    Spec {
        installs: vec![
            (Some("/b/proj"), "zed", "1.0.0", 1),
            (Some("/a/proj"), "zed", "1.0.1", 2),
            (None, "zed", "1.3.0", 3),
            (None, "jira", "1.2.0", 4),
            (None, "zed", "2.0.0", 5),
        ],
        approvals: vec![
            (9, false, 10, vec![]),
            (
                2,
                true,
                20,
                vec![("jira.project", json!("PROJ")), ("jira.limit", json!(5))],
            ),
            (9, true, 30, vec![]),
            (7, true, 5, vec![("a.b", json!(true))]),
        ],
    }
}

fn build_daemon(spec: &Spec) -> daemon::TrustFile {
    let mut file = daemon::TrustFile::empty();
    for (project, name, release, n) in &spec.installs {
        file = file
            .with_install(daemon::PluginInstall {
                scope: match project {
                    Some(project) => daemon::Scope::Project((*project).to_owned()),
                    None => daemon::Scope::Host,
                },
                name: (*name).to_owned(),
                release: daemon::Release::parse(release).unwrap(),
                hash: h(*n),
                at_ms: *n,
            })
            .unwrap();
    }
    for (n, user, at_ms, settings) in &spec.approvals {
        file = file.with_approval(daemon::ManifestApproval {
            hash: h(*n),
            space: "/Users/u/proj".to_owned(),
            panel: "issues".to_owned(),
            origin: if *user {
                daemon::Origin::User
            } else {
                daemon::Origin::Agent
            },
            at_ms: *at_ms,
            settings: settings
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
        });
    }
    file
}

fn build_cli(spec: &Spec) -> cli_trust::TrustFile {
    let mut file = cli_trust::TrustFile::empty();
    for (project, name, release, n) in &spec.installs {
        file = file
            .with_install(cli_trust::PluginInstall {
                scope: match project {
                    Some(project) => cli_trust::Scope::Project((*project).to_owned()),
                    None => cli_trust::Scope::Host,
                },
                name: (*name).to_owned(),
                release: cli::Release::parse(release).unwrap(),
                hash: h(*n),
                at_ms: *n,
            })
            .unwrap();
    }
    for (n, user, at_ms, settings) in &spec.approvals {
        file = file.with_approval(cli_trust::ManifestApproval {
            hash: h(*n),
            space: "/Users/u/proj".to_owned(),
            panel: "issues".to_owned(),
            origin: if *user {
                cli_trust::Origin::User
            } else {
                cli_trust::Origin::Agent
            },
            at_ms: *at_ms,
            settings: settings
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect::<BTreeMap<_, _>>(),
        });
    }
    file
}

#[test]
fn both_encode_trust_json_alike() {
    let spec = spec();
    let (daemon_file, cli_file) = (build_daemon(&spec), build_cli(&spec));
    let text = daemon_file.encode();
    assert_eq!(cli_file.encode(), text);
    assert_eq!(
        text,
        format!(
            r#"{{
  "version": 1,
  "plugins": [
    {{
      "scope": "host",
      "name": "jira",
      "release": "1.2.0",
      "hash": "{}",
      "at_ms": 4
    }},
    {{
      "scope": "host",
      "name": "zed",
      "release": "2.0.0",
      "hash": "{}",
      "at_ms": 5
    }},
    {{
      "scope": "project",
      "project": "/a/proj",
      "name": "zed",
      "release": "1.0.1",
      "hash": "{}",
      "at_ms": 2
    }},
    {{
      "scope": "project",
      "project": "/b/proj",
      "name": "zed",
      "release": "1.0.0",
      "hash": "{}",
      "at_ms": 1
    }}
  ],
  "manifests": [
    {{
      "hash": "{}",
      "space": "/Users/u/proj",
      "panel": "issues",
      "origin": "user",
      "at_ms": 20,
      "settings": {{
        "jira.limit": 5,
        "jira.project": "PROJ"
      }}
    }},
    {{
      "hash": "{}",
      "space": "/Users/u/proj",
      "panel": "issues",
      "origin": "user",
      "at_ms": 5,
      "settings": {{
        "a.b": true
      }}
    }},
    {{
      "hash": "{}",
      "space": "/Users/u/proj",
      "panel": "issues",
      "origin": "agent",
      "at_ms": 10,
      "settings": {{}}
    }}
  ]
}}
"#,
            h(4),
            h(5),
            h(2),
            h(1),
            h(2),
            h(7),
            h(9)
        )
    );
    // Each crate parses the other's output, and the empty file encodes alike.
    assert_eq!(cli_trust_parse(text.as_bytes()).unwrap().1, text);
    assert_eq!(daemon_trust(text.as_bytes()).unwrap().1, text);
    assert_eq!(
        cli_trust::TrustFile::empty().encode(),
        daemon::TrustFile::empty().encode()
    );

    // The caps evict the same records: a file at 4096 user approvals takes one more.
    let records: Vec<Value> = (0..4_096).map(|n| approval_json(n + 100, "user")).collect();
    let bytes = trust(vec![], records);
    let daemon_full = daemon::parse_trust_file(&bytes).unwrap();
    let cli_full = cli_trust::parse_trust_file(&bytes).unwrap();
    // The new one stays, also when the clock ran behind.
    for at_ms in [1_000_000, 0] {
        let spec = Spec {
            installs: vec![],
            approvals: vec![(1, true, at_ms, vec![])],
        };
        let extra_daemon = build_daemon(&spec).manifests()[0].clone();
        let extra_cli = build_cli(&spec).manifests()[0].clone();
        let (daemon_after, cli_after) = (
            daemon_full.with_approval(extra_daemon),
            cli_full.with_approval(extra_cli),
        );
        assert_eq!(cli_after.encode(), daemon_after.encode());
        assert_eq!(cli_after.manifests().len(), 4_096);
        assert!(cli_after.approval(&h(100)).is_none());
        assert!(cli_after.approval(&h(1)).is_some());
    }
}

/// Both crates read and write the page records alike, and refuse the same ones in the same words.
#[test]
fn both_read_page_records_alike() {
    let record = |change: &dyn Fn(&mut Value)| {
        let mut record = json!({
            "space": "/s", "panel": "p", "folder": "12-34", "origin": "agent",
            "grant": "changes", "hosts": ["b.example", "a.example"], "version": h(1),
            "key": h(2), "at_ms": 3
        });
        change(&mut record);
        record
    };
    let file = |pages: Vec<Value>| json!({ "version": 1, "pages": pages }).to_string();
    let same = record(&|_| {});
    let read = daemon_trust(file(vec![same.clone()]).as_bytes());
    assert!(read.is_ok(), "{read:?}");
    for (name, pages) in [
        ("one record", vec![same.clone()]),
        ("a repeated page", vec![same.clone(), same]),
        ("any site", vec![record(&|r| r["hosts"] = json!(["*"]))]),
        (
            "a revoked page",
            vec![record(&|r| r["grant"] = json!("revoked"))],
        ),
        (
            "a bad site",
            vec![record(&|r| r["hosts"] = json!(["localhost"]))],
        ),
        ("a bad grant", vec![record(&|r| r["grant"] = json!("all"))]),
        (
            "a bad folder",
            vec![record(&|r| r["folder"] = json!("a/b"))],
        ),
        ("a bad key", vec![record(&|r| r["key"] = json!("k"))]),
        ("another field", vec![record(&|r| r["x"] = json!(1))]),
    ] {
        let text = file(pages);
        assert_eq!(
            cli_trust_parse(text.as_bytes()),
            daemon_trust(text.as_bytes()),
            "{name}"
        );
    }
}

// --- The plugin store: `combine_cli::plugin_store` and `FsHostTrust` accept the same folders.

const STORE_LOADER: &str = "export default async () => [];";

fn store_manifest(release: &str) -> String {
    json!({ "version": 1, "name": "jira", "release": release, "panels": {
        "issue-list": { "title": "Issues", "produces": "combine/issue@1", "loader": "l.js",
            "paging": { "mode": "snapshot", "key": "/ref" } } } })
    .to_string()
}

/// A plugin's files, as an install writes them.
fn store_files() -> Vec<(String, Vec<u8>)> {
    vec![
        (
            "plugin.json".to_owned(),
            store_manifest("1.2.0").into_bytes(),
        ),
        ("l.js".to_owned(), STORE_LOADER.as_bytes().to_vec()),
    ]
}

fn files_hash(files: &[(String, Vec<u8>)]) -> String {
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    cli::plugin_hash(&refs)
}

/// One store layout: the files written to `plugins/<hash>/` (with the hash of `files` unless
/// `hash` overrides it), the install's release, and a change made to the folder afterwards.
struct StoreCase {
    what: &'static str,
    files: Vec<(String, Vec<u8>)>,
    hash: Option<String>,
    release: &'static str,
    after: fn(cfg: &std::path::Path, folder: &std::path::Path),
    reason: Option<&'static str>,
}

fn store_case(
    what: &'static str,
    files: Vec<(String, Vec<u8>)>,
    after: fn(&std::path::Path, &std::path::Path),
    reason: Option<&'static str>,
) -> StoreCase {
    StoreCase {
        what,
        files,
        hash: None,
        release: "1.2.0",
        after,
        reason,
    }
}

fn with_file(path: &str, bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut files = store_files();
    files.retain(|(p, _)| p != path);
    files.push((path.to_owned(), bytes.to_vec()));
    files
}

/// A plugin whose one panel type draws a page, which has the file `big.bin` of `bytes`.
fn page_file(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let manifest = json!({ "version": 1, "name": "jira", "release": "1.2.0", "panels": {
        "board": { "title": "Board", "page": "pages/board", "loader": "l.js" } } });
    let mut files = with_file("plugin.json", manifest.to_string().as_bytes());
    files.push(("pages/board/index.html".to_owned(), b"<p></p>".to_vec()));
    files.push(("pages/board/big.bin".to_owned(), bytes.to_vec()));
    files
}

/// The same with files of 1,048,576 bytes, `index.html` too, that make `n` of them in all.
fn page_files(n: usize) -> Vec<(String, Vec<u8>)> {
    let large = vec![b'x'; 1_048_576];
    let mut files = page_file(b"");
    files.retain(|(path, _)| !path.starts_with("pages/"));
    let names = ["index.html", "1.bin", "2.bin", "3.bin"];
    for name in &names[..n] {
        files.push((format!("pages/board/{name}"), large.clone()));
    }
    files
}

fn mkfifo(path: &std::path::Path) {
    let made = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success());
}

const FOREIGN: &str = "its store folder holds a file the installer didn't write";
const MISMATCH: &str = "its installed files no longer match the approved plugin hash; reinstall it";
const MISSING: &str = "its installed files are missing; reinstall it";
const STORE: &str = "its plugin store folder is a symlink or isn't a folder";

fn store_cases() -> Vec<StoreCase> {
    use std::fs;
    use std::os::unix::fs::symlink;
    let none = |_: &std::path::Path, _: &std::path::Path| {};
    let deep: String = (0..8).map(|i| format!("d{i}/")).collect::<String>() + "x.js";
    vec![
        store_case("an intact copy", store_files(), none, None),
        store_case("no store folder", store_files(), |cfg, _| fs::remove_dir_all(cfg.join("plugins")).unwrap(), Some(MISSING)),
        store_case("a symlinked store", store_files(), |cfg, _| {
            let elsewhere = cfg.with_file_name("elsewhere");
            fs::rename(cfg.join("plugins"), &elsewhere).unwrap();
            symlink(&elsewhere, cfg.join("plugins")).unwrap();
        }, Some(STORE)),
        store_case("a store that is a file", store_files(), |cfg, _| {
            fs::remove_dir_all(cfg.join("plugins")).unwrap();
            fs::write(cfg.join("plugins"), "x").unwrap();
        }, Some(STORE)),
        store_case("no hash folder", store_files(), |_, folder| fs::remove_dir_all(folder).unwrap(), Some(MISSING)),
        store_case("a symlinked hash folder", store_files(), |cfg, folder| {
            let elsewhere = cfg.with_file_name("elsewhere");
            fs::rename(folder, &elsewhere).unwrap();
            symlink(&elsewhere, folder).unwrap();
        }, Some(FOREIGN)),
        store_case("a hash folder that is a file", store_files(), |_, folder| {
            fs::remove_dir_all(folder).unwrap();
            fs::write(folder, "x").unwrap();
        }, Some(FOREIGN)),
        store_case("a symlinked file", store_files(), |cfg, folder| {
            let elsewhere = cfg.with_file_name("elsewhere.js");
            fs::rename(folder.join("l.js"), &elsewhere).unwrap();
            symlink(&elsewhere, folder.join("l.js")).unwrap();
        }, Some(FOREIGN)),
        store_case("a dot file", store_files(), |_, folder| fs::write(folder.join(".DS_Store"), "x").unwrap(), Some(FOREIGN)),
        store_case("a FIFO", store_files(), |_, folder| mkfifo(&folder.join("p.js")), Some(FOREIGN)),
        store_case("a name the installer wouldn't write", with_file("bad name.js", b"x"), none, Some(FOREIGN)),
        store_case("nesting past the limit", with_file(&deep, b"x"), none, Some(FOREIGN)),
        store_case("a file over the size limit", with_file("big.js", &vec![b'x'; 204_801]), none, Some(FOREIGN)),
        store_case("a page with a file as large as one may be", page_files(3), none, None),
        store_case("more page files than fit", page_files(4), none, Some(FOREIGN)),
        store_case("a file over a page file's limit", page_file(&vec![b'x'; 1_048_577]), none, Some(FOREIGN)),
        store_case("a page's file changed", page_files(1), |_, folder| fs::write(folder.join("pages/board/index.html"), "changed").unwrap(), Some(MISMATCH)),
        store_case("a changed loader", store_files(), |_, folder| fs::write(folder.join("l.js"), "changed").unwrap(), Some(MISMATCH)),
        store_case("an added file", store_files(), |_, folder| fs::write(folder.join("extra.js"), "x").unwrap(), Some(MISMATCH)),
        store_case("a removed loader", store_files(), |_, folder| fs::remove_file(folder.join("l.js")).unwrap(), Some(MISMATCH)),
        store_case("no plugin.json", vec![("l.js".to_owned(), STORE_LOADER.as_bytes().to_vec())], none, Some(MISSING)),
        store_case("a plugin.json that fails its checks", with_file("plugin.json", b"{}"), none, Some("its plugin.json can't be used (version): plugin.json must be an object whose version is 1")),
        store_case("a loader that isn't UTF-8", with_file("l.js", &[0xff, 0xfe]), none, Some("its plugin.json can't be used (files): panels.issue-list.loader isn't UTF-8 text")),
        StoreCase {
            what: "a plugin.json naming another release",
            files: store_files(),
            hash: None,
            release: "1.3.0",
            after: none,
            reason: Some("its plugin.json names jira 1.2.0, not the installed jira 1.3.0"),
        },
        StoreCase {
            what: "the files of another plugin hash",
            files: store_files(),
            hash: Some("c".repeat(64)),
            release: "1.2.0",
            after: none,
            reason: Some(MISMATCH),
        },
    ]
}

fn shared_store_outcome(case: &StoreCase) -> Result<(), String> {
    use std::fs;
    use std::sync::Arc;

    use combine_cli::plugin_store;
    use combined::adapters::fs::host_trust::FsHostTrust;
    use combined::ports::HostTrust;

    let dir = combined::testing::ShortTempDir::new();
    let cfg = dir.path().join("cfg");
    let hash = case.hash.clone().unwrap_or_else(|| files_hash(&case.files));
    let folder = cfg.join("plugins").join(&hash);
    for (path, bytes) in &case.files {
        let target = folder.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, bytes).unwrap();
    }
    let install = cli_trust::PluginInstall {
        scope: cli_trust::Scope::Host,
        name: "jira".to_owned(),
        release: cli::Release::parse(case.release).unwrap(),
        hash,
        at_ms: 1,
    };
    let file = cli_trust::TrustFile::empty()
        .with_install(install.clone())
        .unwrap();
    fs::write(cfg.join("trust.json"), file.encode()).unwrap();
    (case.after)(&cfg, &folder);

    let trust = FsHostTrust::unwatched(&cfg, Arc::new(|_: &str| {}));
    let daemon = trust.current().plugins[0]
        .approved
        .as_ref()
        .map(|_| ())
        .map_err(String::clone);
    let cli = plugin_store::load(&cfg, &install)
        .map(|_| ())
        .map_err(|refusal| refusal.reason(&install));
    assert_eq!(cli, daemon, "{}", case.what);
    daemon
}

#[test]
fn both_accept_and_refuse_the_same_store_folders() {
    for case in store_cases() {
        let daemon = shared_store_outcome(&case);
        match case.reason {
            None => assert_eq!(daemon, Ok(()), "{}", case.what),
            Some(reason) => {
                let got = daemon.clone().unwrap_err();
                assert_eq!(got, reason, "{}", case.what);
            }
        }
    }
}

fn check_event_store(what: &'static str, events: &str, expected: Result<(), (&str, &str)>) {
    let base = store_manifest("1.2.0");
    let manifest = format!("{},\"events\":{events}}}", base.strip_suffix('}').unwrap());
    check_manifest_in_store(what, &manifest, expected);
}

fn check_manifest_in_store(what: &'static str, manifest: &str, expected: Result<(), (&str, &str)>) {
    let case = store_case(
        what,
        with_file("plugin.json", manifest.as_bytes()),
        |_, _| {},
        None,
    );
    let got = shared_store_outcome(&case);
    match expected {
        Ok(()) => assert_eq!(got, Ok(()), "{what}"),
        Err((kind, detail)) => {
            let reason = got.expect_err(what);
            assert!(
                reason.starts_with(&format!("its plugin.json can't be used ({kind}): "))
                    && reason.contains(detail),
                "{what}: {reason}"
            );
        }
    }
}

fn event_declaration(schema: Value) -> Value {
    json!({"description":"Changed","emitters":["loader","view","agent"],"schema":schema})
}

#[test]
fn both_stores_enforce_the_closed_declaration_and_utf8_limits() {
    let entry = event_declaration(json!({"type":"object"}));
    let rows = [
        ("null events", json!(null), "events must be an object"),
        ("empty events", json!({}), "events must be an object"),
        ("event list", json!([entry]), "events must be an object"),
        ("bad name", json!({"oops/no":entry}), "events has a name"),
        (
            "long name",
            json!({"x".repeat(65):entry}),
            "events has a name",
        ),
        (
            "null entry",
            json!({"x":null}),
            "events.x must be an object",
        ),
        (
            "missing schema",
            json!({"x":{"description":"X","emitters":["agent"]}}),
            "exactly description, emitters and schema",
        ),
        (
            "unknown field",
            json!({"x":{"description":"","emitters":[],"schema":null,"to":"space"}}),
            "exactly description, emitters and schema",
        ),
        (
            "long description",
            json!({"x":{"description":"é".repeat(257),"emitters":[],"schema":null}}),
            "events.x.description",
        ),
        (
            "empty description",
            json!({"x":{"description":"","emitters":[],"schema":null}}),
            "events.x.description",
        ),
    ];
    for (what, value, detail) in rows {
        check_event_store(what, &value.to_string(), Err(("events", detail)));
    }
    for emitters in [
        json!(null),
        json!([]),
        json!(["agent", "agent"]),
        json!(["Loader"]),
        json!([0]),
    ] {
        let mut invalid = entry.clone();
        invalid["emitters"] = emitters;
        invalid["schema"] = Value::Null;
        check_event_store(
            "bad emitters before bad schema",
            &json!({"x":invalid}).to_string(),
            Err(("events", "events.x.emitters")),
        );
    }

    let mut entry = entry;
    entry["description"] = json!("é".repeat(256));
    let max_name = format!("0._-{}", "x".repeat(60));
    let mut events = json!({max_name:entry});
    for index in 1..16 {
        events[format!("event{index}")] = entry.clone();
    }
    check_event_store(
        "sixteen events at the name and description caps",
        &events.to_string(),
        Ok(()),
    );
    events["one-too-many"] = entry;
    check_event_store(
        "seventeen events",
        &events.to_string(),
        Err(("events", "1 to 16 entries")),
    );
}

#[test]
fn both_stores_apply_structural_and_schema_depth_independently() {
    let check = |what, schema, expected| {
        check_event_store(
            what,
            &json!({"x":event_declaration(schema)}).to_string(),
            expected,
        );
    };
    let properties = |levels| {
        (1..levels).fold(
            json!({"type":"object"}),
            |child, _| json!({"type":"object","properties":{"x":child}}),
        )
    };
    check(
        "properties level 15, structural depth 32",
        properties(15),
        Ok(()),
    );
    check(
        "properties level 16 exceeds structural depth",
        properties(16),
        Err(("json", "deeper than 32")),
    );
    check(
        "another container in the same depth budget",
        {
            let mut schema = json!({"type":["object","null"]});
            for _ in 1..15 {
                schema = json!({"type":"object","properties":{"x":schema}});
            }
            schema
        },
        Err(("json", "deeper than 32")),
    );

    let items = |levels| {
        let array = (2..levels).fold(
            json!({"type":"string"}),
            |child, _| json!({"type":"array","items":child}),
        );
        json!({"type":"object","properties":{"x":array}})
    };
    check(
        "items reach schema level 16 inside structural bound",
        items(16),
        Ok(()),
    );
    check(
        "items reach schema level 17 inside structural bound",
        items(17),
        Err(("events", "subschemas deeper than 16")),
    );

    let enum_value = |depth| (0..depth).fold(json!(0), |child, _| json!([child]));
    check(
        "enum containers at structural depth 32",
        json!({"type":"object","enum":[enum_value(27)]}),
        Ok(()),
    );
    check(
        "enum containers at structural depth 33",
        json!({"type":"object","enum":[enum_value(28)]}),
        Err(("json", "deeper than 32")),
    );
}

#[test]
fn both_stores_enforce_the_other_kind_schema_limits_for_events() {
    let check = |what, schema, expected| {
        check_event_store(
            what,
            &json!({"x":event_declaration(schema)}).to_string(),
            expected,
        );
    };
    let schema_of_size = |bytes| {
        let mut schema = json!({"type":"object","description":""});
        schema["description"] = json!("x".repeat(bytes - schema.to_string().len()));
        schema
    };
    let properties = |n| {
        let values: serde_json::Map<String, Value> = (0..n)
            .map(|i| (format!("p{i}"), json!({"type":"string"})))
            .collect();
        json!({"type":"object","properties":values})
    };
    let enumeration =
        |n| json!({"type":"object","properties":{"x":{"enum":(0..n).collect::<Vec<_>>()}}});
    let pattern = |suffix: &str| json!({"type":"object","properties":{"x":{"pattern":format!("{}{suffix}", "é".repeat(512))}}});
    for (what, schema, expected) in [
        ("schema at compact cap", schema_of_size(16384), Ok(())),
        (
            "over compact cap",
            schema_of_size(16385),
            Err(("events", "16385 bytes of compact JSON text")),
        ),
        ("64 properties", properties(64), Ok(())),
        (
            "65 properties",
            properties(65),
            Err(("events", "has 65 properties")),
        ),
        ("64 enum values", enumeration(64), Ok(())),
        (
            "65 enum values",
            enumeration(65),
            Err(("events", "lists 65 enum values")),
        ),
        ("1024 pattern bytes", pattern(""), Ok(())),
        (
            "1025 pattern bytes",
            pattern("a"),
            Err(("events", "pattern is 1025 bytes")),
        ),
        (
            "unsupported pattern",
            json!({"type":"object","properties":{"x":{"pattern":"(?=x)"}}}),
            Err((
                "events",
                "look-around, including look-ahead and look-behind, is not supported",
            )),
        ),
        (
            "non-object root",
            json!({"type":"array"}),
            Err(("events", "must have type object at its root")),
        ),
        (
            "forbidden subset keyword",
            json!({"type":"object","anyOf":[]}),
            Err(("events", r"anyOf isn\'t in the schema subset")),
        ),
    ] {
        check(what, schema, expected);
    }
}

#[test]
fn structural_errors_and_manifest_phases_keep_their_order_in_both_stores() {
    check_event_store(
        "duplicate keys before declaration checks",
        r#"{"x":{"description":"","emitters":[],"schema":{"type":"object","type":"array"}}}"#,
        Err(("duplicate_key", "repeats a key")),
    );
    check_event_store(
        "validate the earliest entry all the way through its schema",
        r#"{"z":null,"a":{"description":"A","emitters":["view"],"schema":{"type":"array"}}}"#,
        Err((
            "events",
            "events.a.schema: must have type object at its root",
        )),
    );
    let mut manifest: Value = serde_json::from_str(&store_manifest("1.2.0")).unwrap();
    manifest["capabilities"] = json!({"events":[]});
    manifest["events"] = json!(null);
    check_manifest_in_store(
        "no events capability",
        &manifest.to_string(),
        Err(("capabilities", "field other than cli or mcp")),
    );
    manifest["capabilities"] = json!({});
    let panel = &mut manifest["panels"]["issue-list"];
    panel["loader"] = json!("missing.js");
    panel["produces"] = json!("combine/nope@1");
    panel["params"] = json!(false);
    manifest["kinds"] = json!(["absent"]);
    check_manifest_in_store(
        "panel manifest shape before declarations",
        &manifest.to_string(),
        Err(("params", "panels.issue-list.params")),
    );
    manifest["panels"]["issue-list"]
        .as_object_mut()
        .unwrap()
        .remove("params");
    check_manifest_in_store(
        "declarations before registry, loader and kind files",
        &manifest.to_string(),
        Err(("events", "events must be an object")),
    );
    manifest["events"] = json!({"x":event_declaration(json!({"type":"object"}))});
    check_manifest_in_store(
        "registry before files",
        &manifest.to_string(),
        Err(("panel", "panels.issue-list.produces")),
    );
    manifest["panels"]["issue-list"]["produces"] = json!("combine/issue@1");
    check_manifest_in_store(
        "loader before kind files",
        &manifest.to_string(),
        Err(("files", "loader names no file")),
    );
    manifest["panels"]["issue-list"]["loader"] = json!("l.js");
    check_manifest_in_store(
        "missing kind file",
        &manifest.to_string(),
        Err(("files", "kinds/absent.json")),
    );
}

fn daemon_on_event(text: &str) -> Outcome {
    let fail = |e: daemon::ManifestError| (e.kind.as_str().to_owned(), e.detail);
    let value = daemon::parse_strict(text.as_bytes()).expect("the row is JSON");
    let triggers = daemon::parse_on_event("issue-list", &value).map_err(fail)?;
    combined::core::check_on_event("issue-list", &triggers).map_err(fail)?;
    Ok(format!("{triggers:?}"))
}

fn cli_on_event(text: &str) -> Outcome {
    let fail = |e: cli::ManifestError| (e.kind.as_str().to_owned(), e.detail);
    let value = cli_json::parse_strict(text.as_bytes()).expect("the row is JSON");
    let triggers = cli_event::parse_on_event("issue-list", &value).map_err(fail)?;
    cli_event::check_on_event("issue-list", &triggers).map_err(fail)?;
    Ok(format!("{triggers:?}"))
}

/// One `on_event` value, as JSON text, and what both crates must answer: `None` for accepted,
/// else the detail of a `panel` refusal.
struct EventRow {
    what: &'static str,
    value: String,
    refusal: Option<String>,
}

fn event_ok(what: &'static str, value: Value) -> EventRow {
    EventRow {
        what,
        value: value.to_string(),
        refusal: None,
    }
}

fn event_no(what: &'static str, value: Value, detail: impl Into<String>) -> EventRow {
    EventRow {
        what,
        value: value.to_string(),
        refusal: Some(detail.into()),
    }
}

/// A trigger whose schema is `schema`, refused with `tail` after `on_event[0].schema`.
fn schema_no(what: &'static str, schema: Value, tail: &str) -> EventRow {
    event_no(
        what,
        json!([{ "topic": "agent/x", "schema": schema }]),
        format!("panels.issue-list.refresh.on_event[0].schema{tail}"),
    )
}

fn event_rows() -> Vec<EventRow> {
    let at = |i: usize| format!("panels.issue-list.refresh.on_event[{i}]");
    let shape = |i: usize| {
        format!(
            "{} must be an object with a string topic and an optional schema",
            at(i)
        )
    };
    let list = "panels.issue-list.refresh.on_event must be a list of 1 to 16 triggers";
    let grammar = |i: usize| {
        format!("{}.topic must be 1 to 128 bytes of a-z, 0-9, _, ., - and /, starting with a letter or digit: an exact topic, or a prefix ending in .* or /*", at(i))
    };
    let names_none = |i: usize| {
        format!("{}.topic names no topic: give a built-in, agent/<name> or plugin/<plugin>/<name> topic, or a prefix of them ending in .* or /*", at(i))
    };
    let ob = || json!({ "type": "object" });
    vec![
        event_ok("an exact built-in", json!([{ "topic": "agent.status" }])),
        event_ok("issue.selected built-in", json!([{ "topic": "issue.selected" }])),
        event_ok("pull_request.selected built-in", json!([{ "topic": "pull_request.selected" }])),
        event_ok("agent.*", json!([{ "topic": "agent.*" }])),
        event_ok("terminal.*", json!([{ "topic": "terminal.*" }])),
        event_ok("panel.*", json!([{ "topic": "panel.*" }])),
        event_ok("layout.*", json!([{ "topic": "layout.*" }])),
        event_ok("issue.*", json!([{ "topic": "issue.*" }])),
        event_ok("pull_request.*", json!([{ "topic": "pull_request.*" }])),
        event_ok("selected under agent/", json!([{ "topic": "agent/issue.selected", "schema": ob() }])),
        event_ok("exact agent/x", json!([{ "topic": "agent/x", "schema": ob() }])),
        event_ok("exact agent/build.", json!([{ "topic": "agent/build.", "schema": ob() }])),
        event_ok("agent/*", json!([{ "topic": "agent/*", "schema": ob() }])),
        event_ok("agent/build.*", json!([{ "topic": "agent/build.*", "schema": ob() }])),
        event_ok("an undeclared plugin topic", json!([{ "topic": "plugin/x/y." }])),
        event_ok("plugin topic prefixes", json!([
            { "topic": "plugin/*" }, { "topic": "plugin/x/*" }, { "topic": "plugin/x/build.*" }
        ])),
        event_ok(
            "16 entries",
            json!((0..16).map(|i| json!({ "topic": format!("agent/t{i}"), "schema": ob() })).collect::<Vec<_>>()),
        ),
        event_ok(
            "a schema with every keyword",
            json!([{ "topic": "agent/x", "schema": {
                "type": "object", "title": "T", "description": "d", "required": ["a"],
                "additionalProperties": false,
                "properties": {
                    "a": { "type": ["string", "null"], "enum": ["x"], "const": "x", "default": "x",
                        "minLength": 0, "maxLength": 9, "pattern": "a+", "format": "uri" },
                    "b": { "type": "number", "minimum": -1.5, "maximum": 2 },
                    "c": { "type": "array", "items": { "type": "integer" }, "minItems": 0, "maxItems": 3 }
                } } }]),
        ),
        // Phase 1.
        event_no("no entries", json!([]), list),
        event_no("17 entries", json!((0..17).map(|i| json!({ "topic": format!("agent/t{i}") })).collect::<Vec<_>>()), list),
        event_no("not an array", json!({ "topic": "agent.status" }), list),
        event_no("a string", json!("agent.status"), list),
        event_no("an entry that isn't an object", json!([{ "topic": "agent.status" }, "agent.turn"]), shape(1)),
        event_no("an unknown key", json!([{ "topic": "agent.status", "x": 1 }]), shape(0)),
        event_no("no topic", json!([{ "schema": ob() }]), shape(0)),
        event_no("a topic that isn't a string", json!([{ "topic": 5 }]), shape(0)),
        event_no(
            "a schema that isn't an object",
            json!([{ "topic": "agent/x", "schema": "object" }]),
            format!("{}.schema must be an object", at(0)),
        ),
        event_no(
            "a schema list",
            json!([{ "topic": "agent/x", "schema": [] }]),
            format!("{}.schema must be an object", at(0)),
        ),
        event_no(
            "a duplicate",
            json!([{ "topic": "agent.status" }, { "topic": "agent.status" }]),
            format!("{}.topic repeats on_event[0]", at(1)),
        ),
        event_no(
            "a duplicate of the second entry",
            json!([{ "topic": "agent.turn" }, { "topic": "agent.status" }, { "topic": "agent.status" }]),
            format!("{}.topic repeats on_event[1]", at(2)),
        ),
        event_no(
            "a shape error before a duplicate",
            json!([{ "topic": "a.b" }, { "topic": "a.b", "x": 1 }]),
            shape(1),
        ),
        event_no(
            "a bad schema shape before a bad grammar",
            json!([{ "topic": "", "schema": 1 }]),
            format!("{}.schema must be an object", at(0)),
        ),
        // Phase 2.
        event_no("an empty topic", json!([{ "topic": "" }]), grammar(0)),
        event_no("a 129 byte topic", json!([{ "topic": "a".repeat(129) }]), grammar(0)),
        event_no("an uppercase topic", json!([{ "topic": "Agent.status" }]), grammar(0)),
        event_no(".*", json!([{ "topic": ".*" }]), grammar(0)),
        event_no("*", json!([{ "topic": "*" }]), grammar(0)),
        event_no("a leading dot", json!([{ "topic": ".agent" }]), grammar(0)),
        event_no("an exact topic ending in /", json!([{ "topic": "agent/" }]), grammar(0)),
        event_no("a space in a topic", json!([{ "topic": "agent status" }]), grammar(0)),
        event_no("a second entry's grammar", json!([{ "topic": "agent.status" }, { "topic": "A" }]), grammar(1)),
        event_no("a star inside a name", json!([{ "topic": "terminal.cr*" }]), grammar(0)),
        event_no("an exact name cut short", json!([{ "topic": "terminal.cr" }]), names_none(0)),
        event_no("foo.bar", json!([{ "topic": "foo.bar" }]), names_none(0)),
        event_no("space.*", json!([{ "topic": "space.*" }]), names_none(0)),
        event_no("an extra plugin topic segment", json!([{ "topic": "plugin/x/y/z" }]), names_none(0)),
        event_no("a prefix of no valid plugin topic", json!([{ "topic": "plugin/x/y/*" }]), names_none(0)),
        event_no("a plugin prefix with a schema", json!([{ "topic": "plugin/x/*", "schema": ob() }]),
            format!("{} listens to plugin/ topics, whose owning plugins supply the schemas, so it must not give a schema", at(0))),
        event_no("foo/*", json!([{ "topic": "foo/*" }]), names_none(0)),
        event_no("a built-in name with a tail", json!([{ "topic": "agent.status.x.*" }]), names_none(0)),
        event_no("the whole of a built-in as a prefix", json!([{ "topic": "agent.status.*" }]), names_none(0)),
        event_no(
            "agent/x without a schema",
            json!([{ "topic": "agent/x" }]),
            format!("{} listens to agent/ topics, so it must give the schema their payloads must pass", at(0)),
        ),
        event_no(
            "agent/* without a schema",
            json!([{ "topic": "agent/*" }]),
            format!("{} listens to agent/ topics, so it must give the schema their payloads must pass", at(0)),
        ),
        event_no(
            "a built-in with a schema",
            json!([{ "topic": "agent.status", "schema": ob() }]),
            format!("{} listens to built-in topics, whose payloads are fixed, so it must not give a schema", at(0)),
        ),
        event_no(
            "a built-in prefix with a schema",
            json!([{ "topic": "panel.*", "schema": ob() }]),
            format!("{} listens to built-in topics, whose payloads are fixed, so it must not give a schema", at(0)),
        ),
        event_no(
            "a root without type object",
            json!([{ "topic": "agent/x", "schema": { "properties": {} } }]),
            format!("{}.schema must have \"type\": \"object\" at its root: an event payload is a JSON object", at(0)),
        ),
        event_no(
            "a root of type string",
            json!([{ "topic": "agent/x", "schema": { "type": "string" } }]),
            format!("{}.schema must have \"type\": \"object\" at its root: an event payload is a JSON object", at(0)),
        ),
        event_no(
            "a root type list",
            json!([{ "topic": "agent/x", "schema": { "type": ["object"] } }]),
            format!("{}.schema must have \"type\": \"object\" at its root: an event payload is a JSON object", at(0)),
        ),
        event_no(
            "the subset load before the root type",
            json!([{ "topic": "agent/x", "schema": { "enum": [] } }]),
            format!("{}.schema: enum has a value the subset refuses", at(0)),
        ),
        event_no(
            "the first entry's refusal wins",
            json!([{ "topic": "agent/a" }, { "topic": "foo.bar" }]),
            format!("{} listens to agent/ topics, so it must give the schema their payloads must pass", at(0)),
        ),
        // Every schema refusal.
        schema_no("a nested non-object", json!({ "type": "object", "properties": { "a": 1 } }), "/properties/a: isn't an object"),
        schema_no("a $ref", json!({ "type": "object", "properties": { "a": { "$ref": "#/x" } } }), "/properties/a: $ref isn't in the schema subset"),
        schema_no("anyOf", json!({ "type": "object", "anyOf": [] }), ": anyOf isn't in the schema subset"),
        schema_no("the first unknown key in byte order", json!({ "type": "object", "oneOf": [], "allOf": [] }), ": allOf isn't in the schema subset"),
        schema_no("a bad type", json!({ "type": "object", "properties": { "a": { "type": "date" } } }), "/properties/a: type has a value the subset refuses"),
        schema_no("a type that isn't text", json!({ "type": 1 }), ": type has a value the subset refuses"),
        schema_no("an empty type list", json!({ "type": [] }), ": type has a value the subset refuses"),
        schema_no("a duplicate type", json!({ "type": "object", "properties": { "a": { "type": ["string", "string"] } } }), "/properties/a: type has a value the subset refuses"),
        schema_no("properties that isn't an object", json!({ "type": "object", "properties": [] }), ": properties has a value the subset refuses"),
        schema_no("a bad required", json!({ "type": "object", "required": "a" }), ": required has a value the subset refuses"),
        schema_no("a required that repeats", json!({ "type": "object", "required": ["a", "a"] }), ": required has a value the subset refuses"),
        schema_no("a required with a number", json!({ "type": "object", "required": [1] }), ": required has a value the subset refuses"),
        schema_no("additionalProperties true", json!({ "type": "object", "additionalProperties": true }), ": additionalProperties has a value the subset refuses"),
        schema_no("an empty enum", json!({ "type": "object", "properties": { "a": { "enum": [] } } }), "/properties/a: enum has a value the subset refuses"),
        schema_no("an enum that isn't a list", json!({ "type": "object", "enum": "a" }), ": enum has a value the subset refuses"),
        schema_no("a non-string title", json!({ "type": "object", "title": 1 }), ": title has a value the subset refuses"),
        schema_no("a non-string description", json!({ "type": "object", "description": [] }), ": description has a value the subset refuses"),
        schema_no("maxLength -1", json!({ "type": "object", "properties": { "a": { "maxLength": -1 } } }), "/properties/a: maxLength has a value the subset refuses"),
        schema_no("a fractional minLength", json!({ "type": "object", "minLength": 1.5 }), ": minLength has a value the subset refuses"),
        schema_no("a negative minItems", json!({ "type": "object", "minItems": -1 }), ": minItems has a value the subset refuses"),
        schema_no("a string maxItems", json!({ "type": "object", "maxItems": "1" }), ": maxItems has a value the subset refuses"),
        schema_no("a non-number minimum", json!({ "type": "object", "properties": { "a": { "minimum": "1" } } }), "/properties/a: minimum has a value the subset refuses"),
        schema_no("a non-number maximum", json!({ "type": "object", "maximum": null }), ": maximum has a value the subset refuses"),
        schema_no("a pattern that isn't text", json!({ "type": "object", "pattern": 1 }), ": pattern has a value the subset refuses"),
        schema_no("the pattern (?=x)", json!({ "type": "object", "properties": { "a": { "pattern": "(?=x)" } } }), "/properties/a: pattern doesn't compile: regex parse error:\n    (?=x)\n    ^^^\nerror: look-around, including look-ahead and look-behind, is not supported"),
        schema_no("format email", json!({ "type": "object", "properties": { "a": { "format": "email" } } }), "/properties/a: format has a value the subset refuses"),
        schema_no("an array items", json!({ "type": "object", "properties": { "a": { "items": [] } } }), "/properties/a: items has a value the subset refuses"),
        schema_no("an items that isn't an object", json!({ "type": "object", "properties": { "a": { "items": 1 } } }), "/properties/a/items: isn't an object"),
        schema_no("a pointer that escapes ~ and /", json!({ "type": "object", "properties": { "a/b~c": { "$ref": "x" } } }), "/properties/a~1b~0c: $ref isn't in the schema subset"),
    ]
}

#[test]
fn both_check_event_triggers_alike() {
    let rows = event_rows();
    assert!(rows.len() >= 80, "{} rows", rows.len());
    for row in rows {
        let daemon = daemon_on_event(&row.value);
        let cli = cli_on_event(&row.value);
        assert_eq!(cli, daemon, "{}: {}", row.what, row.value);
        match (&row.refusal, &cli) {
            (None, Ok(_)) => {}
            (Some(detail), Err((kind, got))) => {
                assert_eq!(kind, "panel", "{}", row.what);
                assert_eq!(got, detail, "{}", row.what);
            }
            (want, got) => panic!("{}: wanted {want:?}, both gave {got:?}", row.what),
        }
    }
}

#[test]
fn both_know_every_built_in_topic() {
    let names: Vec<&str> = combined::core::BUILT_IN_TOPICS
        .iter()
        .map(|known| known.topic)
        .collect();
    assert_eq!(
        names.len(),
        18,
        "a topic added to the daemon needs the CLI's copy"
    );
    for name in names {
        let plain = json!([{ "topic": name }]).to_string();
        let daemon = daemon_on_event(&plain);
        assert!(daemon.is_ok(), "{name}: {daemon:?}");
        assert_eq!(cli_on_event(&plain), daemon, "{name}");

        let typed = json!([{ "topic": name, "schema": { "type": "object" } }]).to_string();
        let daemon = daemon_on_event(&typed);
        assert_eq!(
            daemon,
            Err((
                "panel".to_owned(),
                "panels.issue-list.refresh.on_event[0] listens to built-in topics, whose payloads are fixed, so it must not give a schema".to_owned()
            )),
            "{name}"
        );
        assert_eq!(cli_on_event(&typed), daemon, "{name}");
    }
}

// --- Value approvals: both crates parse, add, shed and encode them alike.

fn value_json(n: u64, key: &str, value: Value) -> Value {
    json!({ "space": "/Users/u/proj", "key": key, "value": value, "at_ms": n })
}

fn trust_with_values(values: Vec<Value>) -> Vec<u8> {
    trust_with(|file| file["values"] = Value::Array(values))
}

#[test]
fn both_handle_value_approvals_alike() {
    let ok = trust_with_values(vec![
        value_json(3, "a.b", json!("x")),
        value_json(1, "a.b", json!(5)),
        value_json(2, "a.a", json!(true)),
    ]);
    let (parsed, text) = cli_trust_parse(&ok).unwrap();
    assert_eq!(daemon_trust(&ok).unwrap(), (parsed.clone(), text.clone()));
    assert!(text.contains("\"values\": ["));
    assert_eq!(cli_trust_parse(text.as_bytes()).unwrap().1, text);
    assert_eq!(daemon_trust(text.as_bytes()).unwrap().1, text);
    // Keys in the order the format shows, after the manifests.
    let value_at = text.find("\"values\"").unwrap();
    assert!(text.find("\"manifests\"").unwrap() < value_at);
    assert!(
        text[value_at..].find("\"space\"").unwrap() < text[value_at..].find("\"key\"").unwrap()
    );

    let good = || value_json(1, "a.b", json!("x"));
    let broken = |edit: &dyn Fn(&mut Value)| {
        let mut item = good();
        edit(&mut item);
        trust_with_values(vec![item])
    };
    let rows: Vec<(&str, Vec<u8>)> = vec![
        ("values not a list", trust_with(|f| f["values"] = json!({}))),
        ("item not an object", trust_with_values(vec![json!(1)])),
        ("relative space", broken(&|i| i["space"] = json!("rel"))),
        ("bad key", broken(&|i| i["key"] = json!("Nope"))),
        ("null value", broken(&|i| i["value"] = json!(null))),
        ("array value", broken(&|i| i["value"] = json!([1]))),
        (
            "long value",
            broken(&|i| i["value"] = json!("x".repeat(4_097))),
        ),
        (
            "edge value",
            broken(&|i| i["value"] = json!("x".repeat(4_096))),
        ),
        ("negative at_ms", broken(&|i| i["at_ms"] = json!(-1))),
        ("extra field", broken(&|i| i["extra"] = json!(1))),
        (
            "missing field",
            broken(&|i| {
                i.as_object_mut().unwrap().remove("key");
            }),
        ),
        ("repeated triple", trust_with_values(vec![good(), good()])),
        (
            "too many",
            trust_with_values(
                (0..=4_096)
                    .map(|n| value_json(1, "a.b", json!(n)))
                    .collect(),
            ),
        ),
        (
            "at the cap",
            trust_with_values((0..4_096).map(|n| value_json(1, "a.b", json!(n))).collect()),
        ),
    ];
    let mut refused = 0;
    for (what, bytes) in rows {
        let (daemon, cli) = (daemon_trust(&bytes), cli_trust_parse(&bytes));
        assert_eq!(cli, daemon, "{what}");
        if let Err((kind, _)) = &cli {
            refused += 1;
            if what != "values not a list" {
                assert_eq!(kind, "value", "{what}");
            }
        }
    }
    assert_eq!(refused, 12);

    // Adding: the newer time wins, order is by space, key and value, and the cap sheds the oldest.
    let (mut d, mut c) = (daemon::TrustFile::empty(), cli_trust::TrustFile::empty());
    for (n, key, value) in [
        (10, "b.k", json!("v")),
        (20, "a.k", json!(2)),
        (30, "b.k", json!("v")),
        (5, "a.k", json!(1)),
    ] {
        d = d.with_value(daemon::ValueApproval {
            space: "/Users/u/proj".to_owned(),
            key: key.to_owned(),
            value: value.clone(),
            at_ms: n,
        });
        c = c.with_value(cli_trust::ValueApproval {
            space: "/Users/u/proj".to_owned(),
            key: key.to_owned(),
            value,
            at_ms: n,
        });
    }
    assert_eq!(c.encode(), d.encode());
    assert_eq!(c.values().len(), 3);
    assert_eq!(c.values()[2].at_ms, 30);

    let full = trust_with_values(
        (0..4_096)
            .map(|n| value_json(100 + n, "a.b", json!(n)))
            .collect(),
    );
    let extra = |n: u64| ("a.b".to_owned(), json!("new"), n);
    let (key, value, at_ms) = extra(9_999);
    let d_after = daemon::parse_trust_file(&full)
        .unwrap()
        .with_value(daemon::ValueApproval {
            space: "/Users/u/proj".to_owned(),
            key: key.clone(),
            value: value.clone(),
            at_ms,
        });
    let c_after =
        cli_trust::parse_trust_file(&full)
            .unwrap()
            .with_value(cli_trust::ValueApproval {
                space: "/Users/u/proj".to_owned(),
                key,
                value,
                at_ms,
            });
    assert_eq!(c_after.encode(), d_after.encode());
    assert_eq!(c_after.values().len(), 4_096);
    assert!(!c_after.values().iter().any(|v| v.at_ms == 100));

    // Existing approvals and installs keep their bytes: a file with no values encodes none.
    assert!(!build_cli(&spec()).encode().contains("values"));
}

// --- The execution manifest version 2: both crates write the same text and hash.

/// The text of the shared kind file `name`.
fn kind_text(name: &str) -> String {
    KINDS
        .iter()
        .find(|(kind, _)| *kind == name)
        .map(|(_, text)| (*text).to_owned())
        .expect(name)
}

/// The manifest both crates build for the panel type `panel_type` of the plugin `plugin`, whose
/// kinds are `kinds` (a reference and the kind file it names). Returns the text after requiring
/// the same text and hash from both.
fn both_manifest(
    plugin: Value,
    panel_type: &str,
    kinds: &[(&str, String)],
    params: &[(&str, Value)],
    settings: &[(&str, Value)],
) -> String {
    let bytes = plugin.to_string().into_bytes();
    let params: BTreeMap<String, Value> = params
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect();
    let settings: BTreeMap<String, Value> = settings
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect();
    let hash = "c".repeat(64);
    let text_of = |reference: &str| {
        kinds
            .iter()
            .find(|(named, _)| *named == reference)
            .map(|(_, text)| text.clone())
    };

    let cli_plugin = cli::parse_plugin_manifest(&bytes).unwrap();
    let cli_kind = |reference: &cli::KindRef| {
        let text = text_of(&reference.to_string())?;
        let id = combine_cli::kinds::KindId::new(&reference.plugin, &reference.kind)?;
        combine_cli::kinds::parse_kind(id, reference.major, text.as_bytes()).ok()
    };
    let built = combine_cli::execution_manifest::panel_manifest(
        "/work/p",
        "host",
        &cli_plugin,
        &hash,
        panel_type,
        &params,
        &settings,
        &cli_kind,
    )
    .unwrap();

    let daemon_plugin = daemon::parse_plugin_manifest(&bytes).unwrap();
    let daemon_kind = |reference: &daemon::KindRef| {
        let text = text_of(&reference.to_string()).unwrap();
        let id = daemon::KindId::new(&reference.plugin, &reference.kind).unwrap();
        combined::core::parse_kind(id, reference.major, text.as_bytes()).unwrap()
    };
    let panel = &daemon_plugin.panels[panel_type];
    let filled = panel.kind.as_ref().map(daemon_kind);
    let mut reads = Vec::new();
    if let Some(filled) = &filled {
        match &panel.reads {
            Some(references) => {
                for reference in references {
                    reads.push(
                        combined::core::ManifestRead::reference(reference, &daemon_kind(reference))
                            .unwrap(),
                    );
                }
            }
            None => reads.extend(combined::core::ManifestRead::default_of(filled)),
        }
    }
    for key in panel.page.iter().flat_map(|page| &page.loads_for) {
        reads.push(combined::core::ManifestRead::Default { key: key.clone() });
    }
    let paging = panel.paging.as_ref().and_then(|paging| {
        let text = |name: &str| paging.get(name)?.as_str().map(str::to_owned);
        Some((text("mode")?, text("key")?))
    });
    let expected = combined::core::ExecutionManifest {
        space: "/work/p".to_owned(),
        plugin_name: daemon_plugin.name.clone(),
        plugin_release: daemon_plugin.release,
        scope: daemon::Scope::Host,
        plugin_hash: hash,
        panel_type: panel_type.to_owned(),
        capabilities: daemon_plugin.capabilities.clone(),
        mcp_capabilities: daemon_plugin.mcp_capabilities.clone(),
        paging,
        params,
        settings,
        kind: filled.as_ref().map(combined::core::ManifestKind::of),
        page: panel.page.is_some(),
        reads,
    };

    assert_eq!(built.canonical_json(), expected.canonical_json());
    assert_eq!(built.manifest_hash(), expected.manifest_hash());
    assert_eq!(
        combine_cli::execution_manifest::parse(&built.canonical_json()).as_ref(),
        Some(&built)
    );
    built.canonical_json()
}

#[test]
fn both_build_the_same_v2_manifest() {
    let acme = |name: &str| (format!("acme@1/{name}"), kind_text(name));
    let jira_detail = ("jira@2/detail".to_owned(), kind_text("detail"));
    let known = |names: &[&str]| -> Vec<(String, String)> {
        let mut kinds: Vec<(String, String)> = names.iter().map(|name| acme(name)).collect();
        kinds.push(jira_detail.clone());
        kinds
    };
    let run = |plugin: Value, panel_type: &str, kinds: Vec<(String, String)>| {
        let kinds: Vec<(&str, String)> = kinds
            .iter()
            .map(|(reference, text)| (reference.as_str(), text.clone()))
            .collect();
        both_manifest(
            plugin,
            panel_type,
            &kinds,
            &[("state", json!("open"))],
            &[("acme.site", json!("é"))],
        )
    };
    let jira = |panels: Value| {
        json!({ "version": 1, "name": "jira", "release": "2.0.0", "kinds": ["detail"],
            "panels": panels })
    };

    // A panel type that produces fills no kind and reads nothing.
    let text = run(
        json!({ "version": 1, "name": "acme", "release": "1.0.0",
            "capabilities": { "cli": ["acme-issues"] },
            "panels": { "issues": { "title": "Issues", "produces": "combine/issue@1",
                "loader": "l.js", "paging": { "mode": "snapshot", "key": "/ref" } } } }),
        "issues",
        known(&[]),
    );
    assert!(text.contains(r#""kind":null"#) && text.contains(r#""reads":[]"#));
    assert!(text.contains(r#""capabilities":{"cli":["acme-issues"],"mcp":[]}"#));

    // A kind with no declared reads reads its own default.
    let text = run(
        jira(
            json!({ "detail-default": { "title": "Issue", "kind": "jira@2/detail",
            "loader": "d.js" } }),
        ),
        "detail-default",
        known(&[]),
    );
    assert!(text
        .contains(r#""reads":[{"key":"selected_issue","kind":null,"schema":null,"value":null}]"#));

    // Two references, in the order the panel type gives them.
    let text = run(
        jira(
            json!({ "issue-detail": { "title": "Issue", "kind": "jira@2/detail",
            "loader": "d.js", "reads": ["acme@1/list", "acme@1/prs"] } }),
        ),
        "issue-detail",
        known(&["list", "prs"]),
    );
    assert!(text.contains(r#""reads":[{"key":"selected_issue","kind":"acme@1/list","schema":{"type":"object"},"value":"/ref"},{"key":"selected_pr","kind":"acme@1/prs""#));

    // A plugin fills another plugin's kind.
    let text = run(
        json!({ "version": 1, "name": "b", "release": "1.0.0",
            "panels": { "mine": { "title": "Mine", "kind": "acme@1/list", "loader": "l.js" } } }),
        "mine",
        known(&["list"]),
    );
    assert!(text.contains(r#""id":"acme/list","major":1"#));
    assert!(text.contains(r#""reads":[]"#));

    // An own record schema is written in its canonical form.
    let own = r#"{"version":1,"title":"Own","record":{"type":"object","properties":{"z":{"type":"string"},"a":{"type":"integer"}}},"view":{}}"#;
    let text = run(
        json!({ "version": 1, "name": "acme", "release": "1.0.0", "kinds": ["own"],
            "panels": { "mine": { "title": "Mine", "kind": "acme@1/own", "loader": "l.js" } } }),
        "mine",
        vec![("acme@1/own".to_owned(), own.to_owned())],
    );
    assert!(text.contains(
        r#""record":{"properties":{"a":{"type":"integer"},"z":{"type":"string"}},"type":"object"}"#
    ));
    assert!(text.contains(r#""selection":null"#));

    // Capabilities are in byte order and the mcp list is empty.
    let text = run(
        json!({ "version": 1, "name": "acme", "release": "1.0.0",
            "capabilities": { "cli": ["gh", "jira-search"] },
            "panels": { "issues": { "title": "Issues", "produces": "combine/issue@1",
                "loader": "l.js" } } }),
        "issues",
        known(&[]),
    );
    assert!(text.contains(r#""capabilities":{"cli":["gh","jira-search"],"mcp":[]}"#));
    assert!(!text.contains(r#""page""#));

    // A page is named, with the keys its loader runs again for.
    let text = run(
        json!({ "version": 1, "name": "acme", "release": "1.0.0",
            "panels": { "board": { "title": "Board", "page": "pages/board", "loader": "l.js",
                "follows": ["b", "a", "c"], "loads_for": ["b", "a"] } } }),
        "board",
        known(&[]),
    );
    assert!(text.contains(r#""kind":null,"page":true,"paging":null"#));
    assert!(text.contains(r#""reads":[{"key":"b","kind":null,"schema":null,"value":null},{"key":"a","kind":null,"schema":null,"value":null}]"#));
}

/// A plugin as the daemon loads it: its `plugin.json`, its kind files and a hash letter.
struct Installed {
    manifest: Value,
    kinds: Vec<(&'static str, String)>,
    hash: char,
}

/// The text the daemon builds for the panel type `panel_type` of the plugin `owner`, through its
/// own resolution (`resolve`, `resolve_panel_kinds`, `from_resolution`), and the text the CLI
/// builds with `panel_manifest` over the same installs. Requires both to be the same text and
/// hash, and returns it.
fn resolved_both(plugins: &[Installed], owner: &str, panel_type: &str) -> String {
    let loaded: Vec<combined::ports::LoadedPlugin> = plugins
        .iter()
        .map(|plugin| {
            let manifest =
                daemon::parse_plugin_manifest(plugin.manifest.to_string().as_bytes()).unwrap();
            let hash = plugin.hash.to_string().repeat(64);
            combined::ports::LoadedPlugin {
                install: daemon::PluginInstall {
                    scope: daemon::Scope::Host,
                    name: manifest.name.clone(),
                    release: manifest.release,
                    hash: hash.clone(),
                    at_ms: 1,
                },
                approved: Ok(std::sync::Arc::new(daemon::ApprovedPlugin {
                    manifest,
                    hash,
                    loaders: BTreeMap::new(),
                    page_files: BTreeMap::new(),
                    kinds: plugin
                        .kinds
                        .iter()
                        .map(|(name, text)| {
                            ((*name).to_owned(), std::sync::Arc::from(text.as_bytes()))
                        })
                        .collect(),
                })),
            }
        })
        .collect();
    let mut index = combined::core::KindIndex::new();
    index.refresh(&loaded);
    let reference = daemon::PluginRef::parse(&format!(
        "{owner}@{}/{panel_type}",
        loaded
            .iter()
            .find(|plugin| plugin.install.name == owner)
            .unwrap()
            .install
            .release
            .major
    ))
    .unwrap();
    let lock = combined::core::LockInput::Missing;
    let resolved = combined::core::resolve(&reference, "/work/p", &loaded, &lock).unwrap();
    let resolution = combined::core::resolve_params(
        &resolved.panel_type.params,
        &BTreeMap::new(),
        combined::core::SettingsInput::Missing,
    )
    .unwrap();
    let kinds =
        combined::core::resolve_panel_kinds(&resolved, "/work/p", &loaded, &lock, &index).unwrap();
    let daemon_side = combined::core::ExecutionManifest::from_resolution(
        "/work/p",
        &resolved,
        &resolution,
        &kinds,
    );

    let bytes = plugins
        .iter()
        .find(|plugin| plugin.manifest["name"] == owner)
        .unwrap()
        .manifest
        .to_string()
        .into_bytes();
    let cli_plugin = cli::parse_plugin_manifest(&bytes).unwrap();
    let cli_kind = |reference: &cli::KindRef| {
        let plugin = plugins.iter().find(|plugin| {
            plugin.manifest["name"] == reference.plugin.as_str()
                && cli::parse_plugin_manifest(plugin.manifest.to_string().as_bytes())
                    .is_ok_and(|parsed| parsed.release.major == reference.major)
        })?;
        let text = &plugin
            .kinds
            .iter()
            .find(|(name, _)| *name == reference.kind)?
            .1;
        let id = combine_cli::kinds::KindId::new(&reference.plugin, &reference.kind)?;
        combine_cli::kinds::parse_kind(id, reference.major, text.as_bytes()).ok()
    };
    let owner_hash = plugins
        .iter()
        .find(|plugin| plugin.manifest["name"] == owner)
        .unwrap()
        .hash
        .to_string()
        .repeat(64);
    let cli_side = combine_cli::execution_manifest::panel_manifest(
        "/work/p",
        "host",
        &cli_plugin,
        &owner_hash,
        panel_type,
        &BTreeMap::new(),
        &BTreeMap::new(),
        &cli_kind,
    )
    .unwrap();

    assert_eq!(cli_side.canonical_json(), daemon_side.canonical_json());
    assert_eq!(cli_side.manifest_hash(), daemon_side.manifest_hash());
    daemon_side.canonical_json()
}

#[test]
fn nonempty_mcp_is_bound_by_both_execution_manifest_producers() {
    let plugin = |mcp: Option<Value>| {
        let mut manifest = json!({
            "version": 1, "name": "acme", "release": "1.0.0",
            "capabilities": { "cli": ["jira-search", "gh"] },
            "panels": { "issues": { "title": "Issues", "produces": "combine/issue@1",
                "loader": "l.js" } }
        });
        if let Some(mcp) = mcp {
            manifest["capabilities"]["mcp"] = mcp;
        }
        // Hold the package hash fixed to isolate the declaration's effect on approval identity.
        Installed {
            manifest,
            kinds: vec![],
            hash: 'a',
        }
    };
    let run = |mcp| resolved_both(&[plugin(mcp)], "acme", "issues");
    let omitted = run(None);
    let empty = run(Some(json!([])));
    assert_eq!(empty, omitted);
    let declared = run(Some(json!(["jira/search", "gh/pr.list", "gh/PR_List"])));
    assert_eq!(
        declared,
        empty.replace(
            r#""mcp":[]"#,
            r#""mcp":["gh/PR_List","gh/pr.list","jira/search"]"#
        )
    );
    assert_ne!(hex(declared.as_bytes()), hex(empty.as_bytes()));
}

#[test]
fn the_daemon_resolution_builds_the_text_the_cli_builds() {
    let acme = || Installed {
        manifest: json!({ "version": 1, "name": "acme", "release": "1.0.0",
            "kinds": ["list", "prs"],
            "panels": { "issues": { "title": "Issues", "produces": "combine/issue@1",
                "loader": "l.js" } } }),
        kinds: vec![("list", kind_text("list")), ("prs", kind_text("prs"))],
        hash: 'a',
    };
    let jira = |panels: Value| Installed {
        manifest: json!({ "version": 1, "name": "jira", "release": "2.0.0",
            "kinds": ["detail"], "panels": panels }),
        kinds: vec![("detail", kind_text("detail"))],
        hash: 'b',
    };

    // The filled kind's own selection.reads is the one read when the type declares none.
    let text = resolved_both(
        &[jira(
            json!({ "p": { "title": "P", "kind": "jira@2/detail", "loader": "l.js" } }),
        )],
        "jira",
        "p",
    );
    assert!(text
        .contains(r#""reads":[{"key":"selected_issue","kind":null,"schema":null,"value":null}]"#));

    // Declared reads, in order, from kinds of another plugin.
    let text = resolved_both(
        &[
            acme(),
            jira(
                json!({ "p": { "title": "P", "kind": "jira@2/detail", "loader": "l.js",
                "reads": ["acme@1/prs", "acme@1/list"] } }),
            ),
        ],
        "jira",
        "p",
    );
    assert!(text.contains(r#""kind":"acme@1/prs""#) && text.contains(r#""kind":"acme@1/list""#));

    // A panel type that fills another plugin's kind.
    let text = resolved_both(
        &[
            acme(),
            jira(json!({ "p": { "title": "P", "kind": "acme@1/list", "loader": "l.js" } })),
        ],
        "jira",
        "p",
    );
    assert!(text.contains(r#""id":"acme/list","major":1"#));

    // A panel type that refreshes on events follows no key, though its kind has a default.
    let text = resolved_both(
        &[jira(
            json!({ "p": { "title": "P", "kind": "jira@2/detail", "loader": "l.js",
            "refresh": { "on_event": [{ "topic": "terminal.*" }] } } }),
        )],
        "jira",
        "p",
    );
    assert!(text.contains(r#""reads":[]"#));
}

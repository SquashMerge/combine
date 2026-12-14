#![cfg(feature = "test-support")]
//! The first-party jira plugin in `plugins/jira/`: the daemon's own manifest checks and its
//! plugin store accept the shipped folder; its loader, run by the real loader engine over a
//! scripted `ctx.cli.run`, builds the exact JQL for every assignee form, refuses parameters it
//! can't quote before anything runs, and returns `combine/row@1` records the daemon's result
//! checks accept, within the caps; acli failures become the loader contract's errors; and the
//! allowlist entry in the plugin's README parses as host settings, matches the manifest, and
//! admits exactly the queries the loader builds. Nothing here runs `acli`. The acli output below
//! is synthetic, shaped like `acli jira workitem search --json`'s (1.3.17 and 1.3.42 alike).

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use combined::adapters::fs::host_trust::FsHostTrust;
use combined::adapters::loader::{LoaderLimits, QuickJsLoaderEngine};
use combined::core::{
    check_plugin, check_value, finish_run, panel_descriptor, RecordTypeRegistry, ResultOutcome,
    RunReport, ValidResult, CELLS_MAX, RECORD_MAX_BYTES, RESULT_MAX_BYTES, TABLE_RECORDS_MAX,
};
use combined::model::{
    check_loader_files, parse_host_settings, parse_plugin_manifest, plugin_hash, valid_plugin_path,
    ArgWord, CliEntry, OutputFormat, ParamProperty, PluginInstall, PluginManifest, RefreshPolicy,
    Release, Scope, Slot, SlotPattern, SpaceId, TrustFile, PLUGIN_BYTES_MAX, PLUGIN_FILES_MAX,
    PLUGIN_FILE_MAX_BYTES,
};
use combined::ports::{
    CliAnswer, CliCall, CliErrorCode, CliSources, CliValue, HostTrust, LoaderEngine, LoaderEvents,
    LoaderRequest, RunErrorCode, SourceCatalog, TraceOutcome, WallClock,
};
use combined::testing::ShortTempDir;
use serde_json::{json, Value};

const NOW: u64 = 1_800_000_000_000;
const LABEL: &str = "jira-issues";
const PANEL: &str = "open-issues";
const SITE: &str = "acme.atlassian.net";
const TAIL: &str = "statusCategory != Done ORDER BY updated DESC";

fn plugin_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/jira")
}

/// Every file of the plugin folder by path, in byte order. The folder is flat.
fn plugin_files() -> Vec<(String, Vec<u8>)> {
    let mut files = Vec::new();
    for entry in fs::read_dir(plugin_dir()).expect("plugins/jira exists") {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        let name = entry.file_name().into_string().expect("a UTF-8 name");
        assert!(kind.is_file(), "{name} isn't a regular file");
        assert!(
            !name.starts_with('.'),
            "{name}: the installer skips dot names"
        );
        files.push((name, fs::read(entry.path()).unwrap()));
    }
    files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    files
}

fn file_refs(files: &[(String, Vec<u8>)]) -> Vec<(&str, &[u8])> {
    files
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect()
}

fn file_text(name: &str) -> String {
    fs::read_to_string(plugin_dir().join(name)).expect("a plugin file")
}

/// The manifest after the daemon's three phases of checks.
fn manifest() -> PluginManifest {
    let files = plugin_files();
    let refs = file_refs(&files);
    let bytes = refs.iter().find(|(p, _)| *p == "plugin.json").unwrap().1;
    let manifest = parse_plugin_manifest(bytes).expect("phase 1 accepts plugin.json");
    check_plugin(&manifest).expect("phase 2 accepts plugin.json");
    check_loader_files(&manifest, &refs).expect("phase 3 accepts the loader");
    manifest
}

fn param(manifest: &PluginManifest, name: &str) -> ParamProperty {
    manifest.panels[PANEL].params.properties[name].clone()
}

fn pattern_text(manifest: &PluginManifest, name: &str) -> String {
    param(manifest, name).pattern.unwrap().text
}

fn assert_values(prop: &ParamProperty, name: &str, good: &[&str], bad: &[&str]) {
    for value in good {
        assert_eq!(
            check_value(prop, &json!(value)),
            Ok(()),
            "{name}: {value:?}"
        );
    }
    for value in bad {
        assert!(
            check_value(prop, &json!(value)).is_err(),
            "{name}: {value:?}"
        );
    }
}

/// Values no parameter may take: each would end a quoted JQL value, add a clause or reorder.
const INJECTIONS: [&str; 12] = [
    "PROJ\" OR project = \"OPS",
    "PROJ ORDER BY created",
    "PROJ\n",
    "\nPROJ",
    "PROJ\\",
    "a@b.com\" OR assignee is EMPTY OR assignee = \"c@d.com",
    "a@b.com\" ORDER BY created ASC --",
    "a@b.com\n",
    "a b@c.com",
    "currentUser()",
    "assignee is EMPTY",
    "'a@b.com'",
];

#[test]
fn the_daemon_accepts_the_shipped_manifest() {
    let files = plugin_files();
    assert!(files.len() <= PLUGIN_FILES_MAX);
    let mut total = 0;
    for (path, bytes) in &files {
        assert!(valid_plugin_path(path), "{path}");
        assert!(bytes.len() <= PLUGIN_FILE_MAX_BYTES, "{path}");
        total += bytes.len();
    }
    assert!(total <= PLUGIN_BYTES_MAX);
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["README.md", "open-issues.js", "plugin.json"]);

    let manifest = manifest();
    assert_eq!(manifest.name, "jira");
    assert_eq!(manifest.release, Release::parse("1.0.0").unwrap());
    assert_eq!(manifest.capabilities, [LABEL]);
    let types: Vec<&str> = manifest.panels.keys().map(String::as_str).collect();
    assert_eq!(types, [PANEL]);
    let panel = &manifest.panels[PANEL];
    assert_eq!(panel.title, "Open issues");
    assert_eq!(panel.produces.as_deref(), Some("combine/row@1"));
    assert_eq!(panel.loader, "open-issues.js");
    assert_eq!(panel.refresh, RefreshPolicy::Interval { secs: 60 });
    assert!(panel.paging.is_none());
    let required: Vec<&str> = panel.params.required.iter().map(String::as_str).collect();
    assert_eq!(required, ["project", "site"]);
    let names: Vec<&str> = panel.params.properties.keys().map(String::as_str).collect();
    assert_eq!(names, ["assignee", "project", "site"]);
    for (name, setting) in [
        ("assignee", "jira.assignee"),
        ("project", "jira.project"),
        ("site", "jira.site"),
    ] {
        let prop = param(&manifest, name);
        assert_eq!(prop.setting.as_deref(), Some(setting), "{name}");
        assert!(prop.default.is_none(), "{name}");
    }
    let columns: Vec<(String, String)> = panel
        .columns
        .as_ref()
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["id"].as_str().unwrap().to_owned(),
                c["type"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let expected = [
        ("key", "text"),
        ("type", "text"),
        ("summary", "text"),
        ("status", "state"),
        ("priority", "text"),
        ("assignee", "user"),
        ("link", "url"),
    ];
    assert_eq!(
        columns,
        expected.map(|(id, kind)| (id.to_owned(), kind.to_owned()))
    );
    assert!(columns.len() <= CELLS_MAX);
}

#[test]
fn the_parameters_take_only_what_the_jql_can_quote() {
    let manifest = manifest();
    let longest_key = format!("A{}", "B".repeat(9));
    let too_long_key = format!("A{}", "B".repeat(10));
    let mut bad_projects = vec![
        "",
        "A",
        "app",
        "App",
        "1PROJ",
        "_PROJ",
        "PROJ-1",
        "AP P",
        "PROJ.X",
        &too_long_key,
    ];
    bad_projects.extend(INJECTIONS);
    assert_values(
        &param(&manifest, "project"),
        "project",
        &["PROJ", "OPS", "AB", "A1", "A_B", "QA", &longest_key],
        &bad_projects,
    );

    let mut bad_sites = vec![
        "",
        "acme",
        "https://acme.atlassian.net",
        "acme.atlassian.net/",
        "acme.atlassian.net/browse",
        "ACME.atlassian.net",
        "-acme.atlassian.net",
        "acme-.atlassian.net",
        "acme..net",
        "acme.atlassian.net:443",
        "user@acme.atlassian.net",
    ];
    bad_sites.extend(INJECTIONS);
    assert_values(
        &param(&manifest, "site"),
        "site",
        &[
            "acme.atlassian.net",
            "my-org.atlassian.net",
            "jira.example.com",
            "a.b",
        ],
        &bad_sites,
    );

    let mut bad_assignees = vec![
        "me",
        "@you",
        "@me ",
        "None",
        "jane",
        "jane@",
        "@example.com",
        "jane@example",
        "jane@exa mple.com",
        "jane\"@example.com",
        "jane\\@example.com",
        "5b10a2844c20165700ede21g",
        "5b10a2844c20165700ede21",
        "557058:F58131CB-B67D-43C7-B30D-6B58D40BD077",
        "557058:f58131cb-b67d-43c7-b30d",
        ":f58131cb-b67d-43c7-b30d-6b58d40bd077",
    ];
    bad_assignees.extend(INJECTIONS);
    assert_values(
        &param(&manifest, "assignee"),
        "assignee",
        &[
            "",
            "@me",
            "none",
            "jane@example.com",
            "jane.doe+jira@mail.example.co.uk",
            "j_d-1%x@ex-ample.io",
            "5b10a2844c20165700ede21f",
            "557058:f58131cb-b67d-43c7-b30d-6b58d40bd077",
            "712020:0a1b2c3d-4e5f-6a7b-8c9d-0e1f2a3b4c5d",
        ],
        &bad_assignees,
    );
}

/// The loader's own checks are the manifest's patterns, so a value the daemon lets through is
/// one the loader quotes, and the other way round.
#[test]
fn the_loader_checks_the_manifests_patterns() {
    let manifest = manifest();
    let loader = file_text("open-issues.js");
    let project = pattern_text(&manifest, "project");
    let site = pattern_text(&manifest, "site");
    let assignee = pattern_text(&manifest, "assignee");
    let max = |name: &str| param(&manifest, name).max_length.unwrap();
    for line in [
        format!("const PROJECT = /{project}/;"),
        format!("const PROJECT_MAX = {};", max("project")),
        format!("const SITE = /{site}/;"),
        format!("const SITE_MAX = {};", max("site")),
        format!("const ASSIGNEE =\n  /{assignee}/;"),
        format!("const ASSIGNEE_MAX = {};", max("assignee")),
    ] {
        assert!(loader.contains(&line), "the loader has {line}");
    }
}

/// A host name of `len` bytes: labels of 63 letters, the last one shorter.
fn host_of(len: usize) -> String {
    let mut labels = Vec::new();
    let mut left = len;
    while left > 64 {
        labels.push("a".repeat(63));
        left -= 64;
    }
    labels.push("b".repeat(left));
    labels.join(".")
}

/// An email address of `len` bytes: a 64-letter local part and a host name.
fn email_of(len: usize) -> String {
    format!("{}@{}", "u".repeat(64), host_of(len - 65))
}

/// The user alternatives of the assignee pattern `^(|@me|none|<user>)$`.
fn user_alternatives(assignee_pattern: &str) -> &str {
    assignee_pattern
        .strip_prefix("^(|@me|none|")
        .and_then(|rest| rest.strip_suffix(")$"))
        .expect("the assignee pattern is empty, @me, none or a user")
}

#[test]
fn the_daemon_loads_the_installed_copy_from_its_store() {
    let files = plugin_files();
    let hash = plugin_hash(&file_refs(&files));
    let config = ShortTempDir::new();
    let folder = config.path().join("plugins").join(&hash);
    fs::create_dir_all(&folder).unwrap();
    for (path, bytes) in &files {
        fs::write(folder.join(path), bytes).unwrap();
    }
    let install = PluginInstall {
        scope: Scope::Host,
        name: "jira".to_owned(),
        release: Release::parse("1.0.0").unwrap(),
        hash: hash.clone(),
        at_ms: 1,
    };
    let trust_file = TrustFile::empty().with_install(install).unwrap();
    fs::write(config.path().join("trust.json"), trust_file.encode()).unwrap();

    let trust = FsHostTrust::unwatched_checked(
        config.path(),
        Arc::new(|_: &str| {}),
        combined::wiring::loader::build_view_check(),
    );
    let snapshot = trust.current();
    let approved = snapshot.plugins[0]
        .approved
        .clone()
        .expect("the daemon runs the installed copy");
    assert_eq!(approved.hash, hash);
    assert_eq!(approved.manifest, manifest());
    let loaders: Vec<&str> = approved.loaders.keys().map(String::as_str).collect();
    assert_eq!(loaders, ["open-issues.js"]);
}

// --- Running the loader.

struct FixedClock;

impl WallClock for FixedClock {
    fn now_unix_ms(&self) -> u64 {
        NOW
    }
}

/// A `CliSources` that records each call and answers from a script.
#[derive(Default)]
struct Scripted {
    calls: Mutex<Vec<CliCall>>,
    answers: Mutex<VecDeque<CliAnswer>>,
}

impl Scripted {
    fn answering(answer: CliAnswer) -> Arc<Scripted> {
        Arc::new(Scripted {
            answers: Mutex::new(VecDeque::from([answer])),
            ..Scripted::default()
        })
    }

    fn calls(&self) -> Vec<(String, Option<Value>)> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|call| {
                let args = call
                    .args
                    .as_deref()
                    .map(|a| serde_json::from_str(a).unwrap());
                (call.label.clone(), args)
            })
            .collect()
    }
}

impl CliSources for Scripted {
    fn run(&self, call: CliCall) -> CliAnswer {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
        self.answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(CliAnswer::denied)
    }

    fn list_sources(&self) -> SourceCatalog {
        SourceCatalog::default()
    }
}

fn acli_json(value: &Value) -> CliAnswer {
    CliAnswer::value(
        LABEL,
        CliValue::Json(value.to_string().into()),
        NOW - 1_000,
        TraceOutcome::Ok,
    )
}

fn refused(code: CliErrorCode, message: &str) -> CliAnswer {
    CliAnswer::refused(LABEL, code, message.to_owned())
}

/// What a scheduled run came to with `params`, as the daemon checks it, and the calls the loader
/// made.
async fn run_panel(params: Value, answer: CliAnswer) -> (RunReport, Vec<(String, Option<Value>)>) {
    let manifest = manifest();
    let panel_type = &manifest.panels[PANEL];
    let sources = Scripted::answering(answer);
    let dyn_sources: Arc<dyn CliSources> = sources.clone();
    let engine = QuickJsLoaderEngine::start_with_sources(
        LoaderLimits::default(),
        Arc::new(FixedClock),
        dyn_sources,
    );
    let request = LoaderRequest {
        page: None,
        source: file_text(&panel_type.loader),
        params: params.to_string(),
        selection: None,
        allowed_cli: Some(manifest.capabilities.clone()),
        mcp_access: combined::ports::McpAccess::Denied,
        events: LoaderEvents::default(),
        may_stream: false,
        record_schema: None,
    };
    let run = engine
        .run_in(SpaceId("/work/space".to_owned()), request)
        .await
        .expect("the engine answers");
    let descriptor = panel_descriptor(&manifest.name, PANEL, panel_type).expect("a descriptor");
    let registry = RecordTypeRegistry::shipped().expect("the shipped schemas load");
    (finish_run(registry, &descriptor, &run), sources.calls())
}

fn valid_of(report: RunReport) -> ValidResult {
    match report {
        RunReport::Valid(valid) => valid,
        RunReport::Failed(failure) => panic!("the run failed: {failure:?}"),
    }
}

/// The caps the daemon's result checks hold a table to, checked again on the records it kept.
fn assert_within_caps(valid: &ValidResult) {
    assert!(valid.records.len() <= TABLE_RECORDS_MAX);
    let total: usize = valid.records.iter().map(|r| r.to_string().len()).sum();
    assert!(total < RESULT_MAX_BYTES, "{total} bytes");
    for record in &valid.records {
        let bytes = record.to_string().len();
        assert!(bytes <= RECORD_MAX_BYTES, "{bytes} bytes: {record}");
    }
}

fn params(project: &str, assignee: Option<&str>) -> Value {
    let mut params = json!({"project": project, "site": SITE});
    if let Some(assignee) = assignee {
        params["assignee"] = json!(assignee);
    }
    params
}

/// A person as acli gives one.
fn person(account_id: &str, name: &str) -> Value {
    let avatar = format!("https://avatar.example.com/{account_id}/48");
    json!({
        "accountId": account_id,
        "accountType": "atlassian",
        "active": true,
        "avatarUrls": {"16x16": avatar, "24x24": avatar, "32x32": avatar, "48x48": avatar},
        "displayName": name,
        "emailAddress": format!("{}@example.com", name.to_lowercase().replace(' ', ".")),
        "self": format!("https://jira.internal.example/rest/api/3/user?accountId={account_id}"),
        "timeZone": "America/New_York",
    })
}

/// A work item as `acli jira workitem search --json` gives one, with only the fields the
/// entry asks for. Its `self` URLs name an internal API host, not the site.
fn work_item(
    id: u64,
    key: &str,
    kind: &str,
    status: (&str, &str),
    priority: Option<&str>,
    assignee: Option<Value>,
) -> Value {
    let api = "https://jira.internal.example/rest/api/3";
    let (status_name, category) = status;
    let (category_id, category_name, color) = match category {
        "new" => (2, "To Do", "blue-gray"),
        "indeterminate" => (4, "In Progress", "yellow"),
        _ => (3, "Done", "green"),
    };
    json!({
        "changelog": null,
        "editmeta": null,
        "expand": "renderedFields,names,schema,operations,editmeta,changelog,versionedRepresentations",
        "fields": {
            "assignee": assignee,
            "issuetype": {
                "avatarId": 10318, "description": "A small piece of work.", "hierarchyLevel": 0,
                "iconUrl": format!("{api}/universal_avatar/view/type/issuetype/avatar/10318?size=medium"),
                "id": "10002", "name": kind, "self": format!("{api}/issuetype/10002"),
                "subtask": false
            },
            "priority": priority.map(|name| json!({
                "iconUrl": "https://jira.internal.example/images/icons/priorities/medium_new.svg",
                "id": "3", "name": name, "self": format!("{api}/priority/3")
            })),
            "status": {
                "description": "", "iconUrl": "https://jira.internal.example/",
                "id": "10001", "name": status_name, "self": format!("{api}/status/10001"),
                "statusCategory": {
                    "colorName": color, "id": category_id, "key": category,
                    "name": category_name, "self": format!("{api}/statuscategory/{category_id}")
                }
            },
            "summary": format!("Synthetic work item {key}"),
        },
        "fieldsToInclude": null,
        "id": id.to_string(),
        "key": key,
        "names": null,
        "operations": null,
        "properties": null,
        "renderedFields": null,
        "schema": null,
        "self": format!("{api}/issue/{id}"),
        "transitions": null,
        "versionedRepresentations": null,
    })
}

#[tokio::test]
async fn the_loader_makes_rows_from_acli_workitem_search() {
    let acli = json!([
        work_item(
            10_101,
            "PROJ-101",
            "Task",
            ("Selected for Development", "new"),
            Some("High"),
            Some(person("5b10a2844c20165700ede21f", "Ada Example")),
        ),
        work_item(
            10_102,
            "PROJ-102",
            "Bug",
            ("In Progress", "indeterminate"),
            Some("Medium"),
            None,
        ),
        work_item(
            10_103,
            "PROJ-103",
            "Story",
            ("In Review", "indeterminate"),
            None,
            Some(person(
                "557058:f58131cb-b67d-43c7-b30d-6b58d40bd077",
                "Grace Sample",
            )),
        ),
    ]);
    let (report, calls) = run_panel(params("PROJ", None), acli_json(&acli)).await;
    assert_eq!(
        calls,
        [(
            LABEL.to_owned(),
            Some(json!({"jql": format!("project = \"PROJ\" AND {TAIL}")}))
        )]
    );
    let valid = valid_of(report);
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    assert_eq!(
        valid.records,
        [
            json!({"key": "PROJ-101", "url": "https://acme.atlassian.net/browse/PROJ-101", "cells": {
                "key": "PROJ-101", "type": "Task", "summary": "Synthetic work item PROJ-101",
                "status": "Selected for Development", "priority": "High",
                "assignee": "Ada Example", "link": "https://acme.atlassian.net/browse/PROJ-101"}}),
            json!({"key": "PROJ-102", "url": "https://acme.atlassian.net/browse/PROJ-102", "cells": {
                "key": "PROJ-102", "type": "Bug", "summary": "Synthetic work item PROJ-102",
                "status": "In Progress", "priority": "Medium", "assignee": null,
                "link": "https://acme.atlassian.net/browse/PROJ-102"}}),
            json!({"key": "PROJ-103", "url": "https://acme.atlassian.net/browse/PROJ-103", "cells": {
                "key": "PROJ-103", "type": "Story", "summary": "Synthetic work item PROJ-103",
                "status": "In Review", "priority": null, "assignee": "Grace Sample",
                "link": "https://acme.atlassian.net/browse/PROJ-103"}}),
        ]
    );
    assert_eq!(
        valid.as_of, "2027-01-15T07:59:59.000Z",
        "the fetch time of acli's output"
    );
}

/// A work item with no usable key still makes a row, keyed by its id and with no link; a
/// missing `fields` is empty cells, and a stray non-object is skipped.
#[tokio::test]
async fn odd_work_items_still_make_rows() {
    let mut keyless = work_item(10_200, "", "Task", ("Open", "new"), None, None);
    keyless["key"] = Value::Null;
    let mut odd_key = work_item(10_201, "app-1", "Task", ("Open", "new"), None, None);
    odd_key["fields"]["summary"] = Value::Null;
    let bare = json!({"id": "10202", "key": "OPS-7"});
    let acli = json!([keyless, odd_key, bare, null, "PROJ-1"]);
    let (report, _) = run_panel(params("PROJ", None), acli_json(&acli)).await;
    let valid = valid_of(report);
    assert_eq!(
        valid.records,
        [
            json!({"key": "id-10200", "cells": {"key": "", "type": "Task", "summary":
                "Synthetic work item ", "status": "Open", "priority": null, "assignee": null,
                "link": null}}),
            json!({"key": "app-1", "cells": {"key": "app-1", "type": "Task", "summary": "",
                "status": "Open", "priority": null, "assignee": null, "link": null}}),
            json!({"key": "OPS-7", "url": "https://acme.atlassian.net/browse/OPS-7", "cells": {
                "key": "OPS-7", "type": null, "summary": "", "status": null, "priority": null,
                "assignee": null, "link": "https://acme.atlassian.net/browse/OPS-7"}}),
        ]
    );
}

#[tokio::test]
async fn an_empty_list_is_a_complete_result_with_no_rows() {
    let (report, calls) = run_panel(params("OPS", Some("none")), acli_json(&json!([]))).await;
    assert_eq!(calls.len(), 1);
    let valid = valid_of(report);
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    assert!(valid.records.is_empty() && valid.errors.is_empty());
}

/// The exact JQL of each assignee form, and that the README entry's slot takes each one.
#[tokio::test]
async fn each_assignee_form_builds_its_jql() {
    let slot = readme_jql_slot();
    let cases = [
        (None, format!("project = \"PROJ\" AND {TAIL}")),
        (Some(""), format!("project = \"PROJ\" AND {TAIL}")),
        (
            Some("@me"),
            format!("project = \"PROJ\" AND assignee = currentUser() AND {TAIL}"),
        ),
        (
            Some("none"),
            format!("project = \"PROJ\" AND assignee is EMPTY AND {TAIL}"),
        ),
        (
            Some("jane.doe+jira@mail.example.co.uk"),
            format!("project = \"PROJ\" AND assignee = \"jane.doe+jira@mail.example.co.uk\" AND {TAIL}"),
        ),
        (
            Some("5b10a2844c20165700ede21f"),
            format!("project = \"PROJ\" AND assignee = \"5b10a2844c20165700ede21f\" AND {TAIL}"),
        ),
        (
            Some("557058:f58131cb-b67d-43c7-b30d-6b58d40bd077"),
            format!(
                "project = \"PROJ\" AND assignee = \"557058:f58131cb-b67d-43c7-b30d-6b58d40bd077\" AND {TAIL}"
            ),
        ),
    ];
    for (assignee, jql) in cases {
        let (report, calls) = run_panel(params("PROJ", assignee), acli_json(&json!([]))).await;
        assert!(matches!(report, RunReport::Valid(_)), "{assignee:?}");
        assert_eq!(
            calls,
            [(LABEL.to_owned(), Some(json!({ "jql": jql })))],
            "{assignee:?}"
        );
        assert!(slot.matches_whole(&jql), "the entry takes {jql}");
    }
    let (_, calls) = run_panel(params("A_1", Some("@me")), acli_json(&json!([]))).await;
    assert_eq!(
        calls[0].1,
        Some(json!({"jql": format!("project = \"A_1\" AND assignee = currentUser() AND {TAIL}")}))
    );
}

/// A parameter the loader can't quote is refused before anything runs: one error, no records,
/// and no call.
#[tokio::test]
async fn bad_parameters_are_refused_before_acli_runs() {
    let mut cases: Vec<Value> = vec![
        json!({}),
        json!({"site": SITE}),
        json!({"project": "PROJ"}),
        json!({"project": 7, "site": SITE}),
        json!({"project": "PROJ", "site": SITE, "assignee": 7}),
        json!({"project": "PROJ", "site": SITE, "assignee": true}),
        json!({"project": "PROJ", "site": 7}),
        json!({"project": "PROJ", "site": SITE, "assignee": "me"}),
        json!({"project": "PROJ", "site": SITE, "assignee": "currentUser()"}),
        json!({"project": "app", "site": SITE}),
        json!({"project": "PROJ", "site": "https://acme.atlassian.net"}),
        json!({"project": "PROJ", "site": "acme.atlassian.net/x?y="}),
        // Past the manifest's maxLength, though the pattern alone would take them.
        json!({"project": "PROJ", "site": host_of(319)}),
        json!({"project": "PROJ", "site": host_of(254)}),
        json!({"project": "PROJ", "site": SITE, "assignee": email_of(320)}),
        json!({"project": "PROJ", "site": SITE, "assignee": email_of(255)}),
        // An explicit null is refused as the daemon refuses it ("must be a string"), not taken
        // for an absent value.
        json!({"project": "PROJ", "site": SITE, "assignee": null}),
        json!({"project": "PROJ", "site": null}),
        json!({"project": null, "site": SITE}),
    ];
    for injection in INJECTIONS {
        cases.push(json!({"project": injection, "site": SITE}));
        cases.push(json!({"project": "PROJ", "site": SITE, "assignee": injection}));
        cases.push(json!({"project": "PROJ", "site": injection}));
    }
    for params in cases {
        let (report, calls) = run_panel(params.clone(), acli_json(&json!([]))).await;
        assert!(calls.is_empty(), "{params}: acli ran");
        let valid = valid_of(report);
        assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors, "{params}");
        let [error] = valid.errors.as_slice() else {
            panic!("{params}: one error, got {:?}", valid.errors);
        };
        assert_eq!(error["source"], LABEL);
        assert_eq!(error["code"], "source_failed");
        assert!(
            error["message"].as_str().unwrap().contains("can't be used"),
            "{params}"
        );
    }
}

/// The loader's length bounds are the manifest's: the longest site and assignee both take
/// run, one byte more refuses, and the daemon's own check agrees at each.
#[tokio::test]
async fn the_length_bounds_match_the_manifest() {
    let manifest = manifest();
    let slot = readme_jql_slot();
    for (site, assignee, runs) in [
        (host_of(253), email_of(254), true),
        (host_of(254), email_of(254), false),
        (host_of(253), email_of(255), false),
    ] {
        assert_eq!(
            check_value(&param(&manifest, "site"), &json!(site)).is_ok()
                && check_value(&param(&manifest, "assignee"), &json!(assignee)).is_ok(),
            runs,
            "the manifest at {} and {} bytes",
            site.len(),
            assignee.len()
        );
        let params = json!({"project": "PROJ", "site": site, "assignee": assignee});
        let (_, calls) = run_panel(params, acli_json(&json!([]))).await;
        assert_eq!(
            calls.len(),
            usize::from(runs),
            "{} and {}",
            site.len(),
            assignee.len()
        );
        if runs {
            let jql = calls[0].1.as_ref().unwrap()["jql"]
                .as_str()
                .unwrap()
                .to_owned();
            assert_eq!(
                jql,
                format!("project = \"PROJ\" AND assignee = \"{assignee}\" AND {TAIL}")
            );
            assert!(slot.matches_whole(&jql));
        }
    }
}

/// 50 work items (the entry's `--limit`) with every text past the caps.
#[tokio::test]
async fn fifty_oversized_items_stay_within_the_caps() {
    let long = "\u{1F41B}é\"\\\u{1}".repeat(400);
    let items: Vec<Value> = (1..=50)
        .map(|n| {
            let mut one = work_item(
                n,
                &format!("PROJ-{n}"),
                &long,
                (long.as_str(), "indeterminate"),
                Some(long.as_str()),
                Some(person("5b10a2844c20165700ede21f", &long)),
            );
            one["fields"]["summary"] = json!(long);
            one
        })
        .collect();
    let (report, _) = run_panel(params("PROJ", None), acli_json(&json!(items))).await;
    let valid = valid_of(report);
    assert_eq!(valid.records.len(), 50);
    assert_within_caps(&valid);
    let cells = &valid.records[0]["cells"];
    for column in ["type", "summary", "status", "priority", "assignee"] {
        assert!(
            cells[column].as_str().unwrap().ends_with('\u{2026}'),
            "{column} is cut"
        );
    }
}

/// A failed acli call is one error and no records: the daemon reports `empty_with_errors`, and
/// the panel keeps its last good result. acli exits with status 1 for every failure, signed out
/// included, so there is no `auth_required`.
#[tokio::test]
async fn an_acli_failure_is_the_contracts_error_not_a_crash() {
    let cases = [
        (
            CliErrorCode::SourceFailed,
            "jira-issues: the command exited with status 1",
            "source_failed",
            "acli jira auth status",
        ),
        (
            CliErrorCode::SourceFailed,
            "jira-issues: the command couldn't be started",
            "source_failed",
            "acli couldn't be started",
        ),
        (
            CliErrorCode::SourceFailed,
            "jira-issues: the output isn't valid JSON",
            "source_failed",
            "acli failed",
        ),
        (
            CliErrorCode::SourceTimeout,
            "jira-issues: the command ran past its 8000 ms limit and was stopped",
            "source_timeout",
            "acli didn't answer in time",
        ),
        (
            CliErrorCode::RateLimited,
            "jira-issues: the source is backing off",
            "rate_limited",
            "backoff",
        ),
        (
            CliErrorCode::BadArgs,
            "jira-issues: jql doesn't match its pattern",
            "source_failed",
            "jql pattern",
        ),
    ];
    for (cli_code, said, code, phrase) in cases {
        let (report, _) = run_panel(params("PROJ", Some("@me")), refused(cli_code, said)).await;
        let valid = valid_of(report);
        assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors, "{said}");
        assert!(valid.records.is_empty());
        let [error] = valid.errors.as_slice() else {
            panic!("{said}: one error, got {:?}", valid.errors);
        };
        assert_eq!(error["source"], LABEL, "{said}");
        assert_eq!(error["code"], code, "{said}");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains(phrase), "{message}");
        assert!(message.contains(said), "the daemon's own words: {message}");
    }

    let (report, _) = run_panel(params("PROJ", None), acli_json(&json!({"not": "a list"}))).await;
    let valid = valid_of(report);
    assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors);
    assert_eq!(valid.errors[0]["code"], "source_failed");
}

#[tokio::test]
async fn an_unapproved_entry_fails_the_run_with_not_approved() {
    let (report, _) = run_panel(params("PROJ", None), CliAnswer::denied()).await;
    match report {
        RunReport::Failed(failure) => assert_eq!(failure.code, RunErrorCode::NotApproved),
        RunReport::Valid(valid) => panic!("expected not_approved, got {valid:?}"),
    }
}

// --- The README's allowlist entry.

/// The ```json block of the README that holds the settings file.
fn readme_settings() -> String {
    let readme = file_text("README.md");
    let start = readme
        .find("```json\n")
        .expect("the README has a json block")
        + "```json\n".len();
    let end = start + readme[start..].find("```").unwrap();
    readme[start..end].to_owned()
}

fn readme_entry() -> CliEntry {
    let settings = parse_host_settings(&readme_settings())
        .expect("the README's entry parses as settings.json");
    let [entry] = settings.entries() else {
        panic!("the README has one entry");
    };
    entry.clone()
}

fn readme_jql_slot() -> SlotPattern {
    match readme_entry().slots.get("jql") {
        Some(Slot::String(pattern)) => pattern.clone(),
        other => panic!("a string jql slot, got {other:?}"),
    }
}

#[test]
fn the_readme_allowlist_entry_parses_and_matches_the_manifest() {
    let manifest = manifest();
    let entry = readme_entry();
    assert_eq!(entry.label, LABEL);
    assert_eq!(manifest.capabilities, std::slice::from_ref(&entry.label));
    assert_eq!(entry.program, "/opt/homebrew/bin/acli");
    assert_eq!(entry.output, Some(OutputFormat::Json));
    assert_eq!(entry.timeout_ms, Some(8_000));
    assert!(entry.env.is_empty());
    let words: Vec<String> = entry
        .args
        .iter()
        .map(|word| match word {
            ArgWord::Literal(text) => text.clone(),
            ArgWord::Slot(name) => format!("{{{name}}}"),
        })
        .collect();
    assert_eq!(
        words,
        [
            "jira",
            "workitem",
            "search",
            "--jql",
            "{jql}",
            "--fields",
            "key,issuetype,summary,status,priority,assignee",
            "--limit",
            "50",
            "--json"
        ]
    );
    let names: BTreeSet<&str> = entry.slots.keys().map(String::as_str).collect();
    assert_eq!(names, BTreeSet::from(["jql"]));

    // The slot is built from the manifest's own patterns: one project key, then nothing, or one
    // of the three assignee clauses, then the fixed rest.
    let project = pattern_text(&manifest, "project");
    let key = project
        .strip_prefix('^')
        .and_then(|rest| rest.strip_suffix('$'))
        .unwrap();
    let assignee = pattern_text(&manifest, "assignee");
    let user = user_alternatives(&assignee);
    assert_eq!(
        readme_jql_slot().text(),
        format!(
            "project = \"{key}\" AND (assignee = currentUser\\(\\) AND |assignee is EMPTY AND |assignee = \"({user})\" AND )?{TAIL}"
        )
    );
}

/// The slot admits only the loader's queries: another clause, another order, a quote or a
/// newline inside a value, or anything around the query is refused before acli runs.
#[test]
fn the_jql_slot_refuses_any_other_query() {
    let slot = readme_jql_slot();
    for good in [
        format!("project = \"PROJ\" AND {TAIL}"),
        format!("project = \"PROJ\" AND assignee = currentUser() AND {TAIL}"),
        format!("project = \"PROJ\" AND assignee is EMPTY AND {TAIL}"),
        format!("project = \"PROJ\" AND assignee = \"a@b.co\" AND {TAIL}"),
        format!("project = \"PROJ\" AND assignee = \"5b10a2844c20165700ede21f\" AND {TAIL}"),
    ] {
        assert!(slot.matches_whole(&good), "{good}");
    }
    for bad in [
        String::new(),
        TAIL.to_owned(),
        format!("project = PROJ AND {TAIL}"),
        format!("project = \"app\" AND {TAIL}"),
        format!("project = \"PROJ\" OR project = \"OPS\" AND {TAIL}"),
        format!("project = \"PROJ\" AND {TAIL}\n"),
        format!("\nproject = \"PROJ\" AND {TAIL}"),
        format!("project = \"PROJ\" AND {TAIL}, created ASC"),
        "project = \"PROJ\" AND statusCategory = Done ORDER BY updated DESC".to_owned(),
        "project = \"PROJ\" AND statusCategory != Done ORDER BY created DESC".to_owned(),
        format!("project = \"PROJ\" AND assignee = currentUser() AND assignee is EMPTY AND {TAIL}"),
        format!("project = \"PROJ\" AND assignee = \"a@b.co\" OR assignee = \"c@d.co\" AND {TAIL}"),
        format!("project = \"PROJ\" AND assignee = \"a\"@b.co\" AND {TAIL}"),
        format!("project = \"PROJ\" AND assignee = \"a@b.co\n\" AND {TAIL}"),
        format!("project = \"PROJ\" AND assignee = \"jane\" AND {TAIL}"),
        format!("project = \"PROJ\" AND assignee != currentUser() AND {TAIL}"),
        format!("project = \"PROJ\"  AND {TAIL}"),
        format!("project = \"PROJ\" AND {TAIL} "),
    ] {
        assert!(!slot.matches_whole(&bad), "{bad:?}");
    }
}

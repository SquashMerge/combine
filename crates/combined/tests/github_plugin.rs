#![cfg(feature = "test-support")]
//! The first-party github plugin in `plugins/github/`: the daemon's own manifest checks and its
//! plugin store accept the shipped folder; each panel's loader, run by the real loader engine
//! over a scripted `ctx.cli.run`, returns `combine/row@1` records the daemon's result checks
//! accept, within the caps; gh failures become the loader contract's errors; and the allowlist
//! entries in the plugin's README parse as host settings and match the manifest, for every
//! repository and assignee form. Nothing here runs `gh`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use combined::adapters::fs::host_trust::FsHostTrust;
use combined::adapters::loader::{LoaderLimits, QuickJsLoaderEngine};
use combined::core::{
    check_plugin, check_value, finish_run, panel_descriptor, RecordTypeRegistry, ResultOutcome,
    RunReport, ValidResult, CELLS_MAX, RECORD_MAX_BYTES, RESULT_MAX_BYTES, TABLE_RECORDS_MAX,
    TAGS_MAX, TAG_MAX_BYTES,
};
use combined::model::{
    check_loader_files, parse_host_settings, parse_plugin_manifest, plugin_hash, valid_plugin_path,
    ArgWord, OutputFormat, PluginInstall, PluginManifest, RefreshPolicy, Release, Scope, Slot,
    SpaceId, TrustFile, PLUGIN_BYTES_MAX, PLUGIN_FILES_MAX, PLUGIN_FILE_MAX_BYTES,
};
use combined::ports::{
    CliAnswer, CliCall, CliErrorCode, CliSources, CliValue, HostTrust, LoaderEngine, LoaderEvents,
    LoaderRequest, RunErrorCode, SourceCatalog, TraceOutcome, WallClock,
};
use combined::testing::ShortTempDir;
use serde_json::{json, Value};

const NOW: u64 = 1_800_000_000_000;
const PANELS: [&str; 3] = ["action-runs", "issues", "pull-requests"];

fn plugin_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/github")
}

/// Every file of the plugin folder by path, in byte order. The folder is flat.
fn plugin_files() -> Vec<(String, Vec<u8>)> {
    let mut files = Vec::new();
    for entry in fs::read_dir(plugin_dir()).expect("plugins/github exists") {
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
    check_loader_files(&manifest, &refs).expect("phase 3 accepts the loaders");
    manifest
}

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

    let manifest = manifest();
    assert_eq!(manifest.name, "github");
    assert_eq!(manifest.release, Release::parse("1.1.0").unwrap());
    assert_eq!(
        manifest.capabilities,
        [
            "github-issues",
            "github-issues-assigned",
            "github-issues-assigned-repo",
            "github-issues-repo",
            "github-issues-unassigned",
            "github-issues-unassigned-repo",
            "github-prs",
            "github-prs-assigned",
            "github-prs-assigned-repo",
            "github-prs-repo",
            "github-prs-unassigned",
            "github-prs-unassigned-repo",
            "github-runs",
            "github-runs-repo"
        ]
    );
    let types: Vec<&str> = manifest.panels.keys().map(String::as_str).collect();
    assert_eq!(types, PANELS);
    for (name, panel) in &manifest.panels {
        assert_eq!(panel.produces.as_deref(), Some("combine/row@1"), "{name}");
        assert_eq!(panel.loader, format!("{name}.js"));
        assert_eq!(
            panel.refresh,
            RefreshPolicy::Interval { secs: 60 },
            "{name}"
        );
        assert!(panel.paging.is_none(), "{name}");
        assert!(
            panel.params.required.is_empty(),
            "{name}: every parameter is optional"
        );
        let names: Vec<&str> = panel.params.properties.keys().map(String::as_str).collect();
        if name == "action-runs" {
            assert_eq!(names, ["repo"], "{name}");
        } else {
            assert_eq!(names, ["assignee", "repo"], "{name}");
            check_assignee_param(name, &panel.params.properties["assignee"]);
        }
        let repo = &panel.params.properties["repo"];
        assert_eq!(repo.setting.as_deref(), Some("github.repo"), "{name}");
        assert!(repo.default.is_none(), "{name}");
        let longest_owner = format!("{}/b", "o".repeat(39));
        let longest_name = format!("a/{}", "n".repeat(100));
        let longest_dotted = format!("a/.{}", "n".repeat(99));
        let good_values = [
            "",
            "SquashMerge/combine",
            "a/b",
            "my-org/repo.name_2",
            "github/.github",
            "a/.b",
            "a/..b",
            "a/_",
            &longest_owner,
            &longest_name,
            &longest_dotted,
        ];
        for good in good_values {
            assert_eq!(check_value(repo, &json!(good)), Ok(()), "{name}: {good:?}");
        }
        // GitHub refuses `.` and `..` as names, and a name over 100 or an owner over 39
        // characters; a space or a third segment isn't owner/name.
        let too_long_owner = format!("{}/b", "o".repeat(40));
        let too_long_name = format!("a/{}", "n".repeat(101));
        let too_long_dotted = format!("a/.{}", "n".repeat(100));
        let bad_values = [
            "combine",
            "-x/y",
            "a/-b",
            "a/b/c",
            "owner/.",
            "owner/..",
            "a b/c",
            "a/b c",
            "a/b;rm",
            "/a",
            "a/",
            &too_long_owner,
            &too_long_name,
            &too_long_dotted,
        ];
        for bad in bad_values {
            assert!(check_value(repo, &json!(bad)).is_err(), "{name}: {bad:?}");
        }
        let columns = panel.columns.as_ref().unwrap().as_array().unwrap();
        assert!(columns.len() <= CELLS_MAX);
        assert!(
            columns
                .iter()
                .any(|c| c["id"] == "link" && c["type"] == "url"),
            "{name}: a link column"
        );
    }
}

/// The assignee parameter of Issues and Pull requests: empty, `@me`, `none` or a GitHub login.
fn check_assignee_param(name: &str, assignee: &combined::model::ParamProperty) {
    assert_eq!(
        assignee.setting.as_deref(),
        Some("github.assignee"),
        "{name}"
    );
    assert!(assignee.default.is_none(), "{name}");
    let longest = "a".repeat(39);
    for good in [
        "",
        "@me",
        "none",
        "octocat",
        "example-user",
        "a",
        "0",
        "A-1",
        "a--b",
        "a-",
        &longest,
    ] {
        assert_eq!(
            check_value(assignee, &json!(good)),
            Ok(()),
            "{name}: {good:?}"
        );
    }
    // A login is 1 to 39 letters, digits and hyphens, not starting with one; nothing else
    // reaches gh's --assignee, so no flag, search qualifier, space or second login does.
    let too_long = "a".repeat(40);
    for bad in [
        "-a",
        "--help",
        "@you",
        "@me ",
        " @me",
        "a b",
        "a,b",
        "a_b",
        "a.b",
        "no:assignee",
        "assignee:x",
        "a\nb",
        "a\"",
        "dependabot[bot]",
        "\u{00e9}",
        &too_long,
    ] {
        assert!(
            check_value(assignee, &json!(bad)).is_err(),
            "{name}: {bad:?}"
        );
    }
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
        name: "github".to_owned(),
        release: Release::parse("1.1.0").unwrap(),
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
    assert_eq!(loaders, ["action-runs.js", "issues.js", "pull-requests.js"]);
}

/// The part of a loader after the helper marker: a loader may import only `@combine/loader`, so
/// each carries the same helpers.
fn helpers(loader: &str) -> String {
    let text = file_text(loader);
    let at = text
        .find("// --- The same helpers in every loader of this plugin")
        .unwrap_or_else(|| panic!("{loader} has the helpers"));
    text[at..].to_owned()
}

#[test]
fn every_loader_carries_the_same_helpers() {
    let issues = helpers("issues.js");
    assert_eq!(helpers("pull-requests.js"), issues);
    assert_eq!(helpers("action-runs.js"), issues);
}

// --- Running the loaders.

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

fn gh_json(label: &str, value: &Value) -> CliAnswer {
    CliAnswer::value(
        label,
        CliValue::Json(value.to_string().into()),
        NOW - 1_000,
        TraceOutcome::Ok,
    )
}

fn refused(label: &str, code: CliErrorCode, message: &str) -> CliAnswer {
    CliAnswer::refused(label, code, message.to_owned())
}

/// What a scheduled run of panel type `panel` came to, with `params`, as the daemon checks it,
/// and the calls its loader made.
async fn run_panel(
    panel: &str,
    params: Value,
    answer: CliAnswer,
) -> (RunReport, Vec<(String, Option<Value>)>) {
    let manifest = manifest();
    let panel_type = &manifest.panels[panel];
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
    let descriptor = panel_descriptor(&manifest.name, panel, panel_type).expect("a descriptor");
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

fn issue(number: u64) -> Value {
    json!({
        "number": number,
        "title": format!("Issue {number}"),
        "labels": [{"id": "LA_1", "name": "bug", "description": "", "color": "d73a4a"},
                   {"id": "LA_2", "name": "help wanted", "description": "", "color": "008672"}],
        "assignees": [{"id": "U_1", "login": "octocat", "name": "The Octocat"}],
        "updatedAt": "2026-12-01T10:00:00Z",
        "url": format!("https://github.com/acme/widgets/issues/{number}"),
    })
}

fn pull(number: u64, draft: bool, review: &str, rollup: Value) -> Value {
    json!({
        "number": number,
        "title": format!("Pull {number}"),
        "author": {"id": "U_1", "is_bot": false, "login": "octocat", "name": "The Octocat"},
        "assignees": [{"id": "U_2", "login": "hubot", "name": "Hubot"},
                      {"id": "U_1", "login": "octocat", "name": "The Octocat"}],
        "isDraft": draft,
        "reviewDecision": review,
        "statusCheckRollup": rollup,
        "updatedAt": "2026-12-01T11:00:00Z",
        "url": format!("https://github.com/acme/widgets/pull/{number}"),
    })
}

fn check_run(status: &str, conclusion: &str) -> Value {
    json!({"__typename": "CheckRun", "name": "verify", "workflowName": "verify",
           "status": status, "conclusion": conclusion,
           "startedAt": "2026-12-01T11:00:00Z", "completedAt": "0001-01-01T00:00:00Z",
           "detailsUrl": "https://github.com/acme/widgets/actions/runs/1/job/2"})
}

fn status_context(state: &str) -> Value {
    json!({"__typename": "StatusContext", "context": "ci/legacy", "state": state,
           "startedAt": "2026-12-01T11:00:00Z", "targetUrl": "https://ci.example.com/1"})
}

fn workflow_run(id: u64, status: &str, conclusion: &str, started: &str) -> Value {
    json!({
        "databaseId": id,
        "workflowName": "verify",
        "headBranch": "main",
        "event": "push",
        "status": status,
        "conclusion": conclusion,
        "startedAt": started,
        "url": format!("https://github.com/acme/widgets/actions/runs/{id}"),
    })
}

#[tokio::test]
async fn the_issues_loader_makes_rows_from_gh_issue_list() {
    let gh = json!([issue(7), {
        "number": 8, "title": "No labels", "labels": [], "assignees": [],
        "updatedAt": "2026-12-02T09:30:00Z", "url": "https://github.com/acme/widgets/issues/8"
    }]);
    let (report, calls) = run_panel("issues", json!({}), gh_json("github-issues", &gh)).await;
    assert_eq!(calls, [("github-issues".to_owned(), None)]);
    let valid = valid_of(report);
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    assert_eq!(
        valid.records,
        [
            json!({"key": "issue-7", "url": "https://github.com/acme/widgets/issues/7", "cells": {
                "number": 7, "title": "Issue 7", "labels": ["bug", "help wanted"],
                "assignees": ["octocat"], "updated": "2026-12-01T10:00:00Z",
                "link": "https://github.com/acme/widgets/issues/7"}}),
            json!({"key": "issue-8", "url": "https://github.com/acme/widgets/issues/8", "cells": {
                "number": 8, "title": "No labels", "labels": [], "assignees": [],
                "updated": "2026-12-02T09:30:00Z",
                "link": "https://github.com/acme/widgets/issues/8"}}),
        ]
    );
    assert_eq!(
        valid.as_of, "2027-01-15T07:59:59.000Z",
        "the fetch time of gh's output"
    );
}

#[tokio::test]
async fn the_pull_requests_loader_makes_rows_from_gh_pr_list() {
    let gh = json!([
        pull(1, true, "", json!([])),
        pull(
            2,
            false,
            "APPROVED",
            json!([check_run("COMPLETED", "SUCCESS"), status_context("SUCCESS")])
        ),
        pull(
            3,
            false,
            "CHANGES_REQUESTED",
            json!([
                check_run("COMPLETED", "SUCCESS"),
                check_run("COMPLETED", "FAILURE")
            ])
        ),
        pull(
            4,
            false,
            "REVIEW_REQUIRED",
            json!([
                check_run("IN_PROGRESS", ""),
                check_run("COMPLETED", "SKIPPED")
            ])
        ),
        pull(5, false, "", json!([status_context("PENDING")])),
        pull(
            6,
            false,
            "",
            json!([check_run("QUEUED", ""), status_context("ERROR")])
        ),
        pull(7, false, "", json!([check_run("COMPLETED", "CANCELLED")])),
        pull(8, false, "", json!([check_run("COMPLETED", "NEUTRAL")])),
    ]);
    let (report, calls) = run_panel("pull-requests", json!({}), gh_json("github-prs", &gh)).await;
    assert_eq!(calls, [("github-prs".to_owned(), None)]);
    let valid = valid_of(report);
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    assert_eq!(
        valid.records[1],
        json!({"key": "pr-2", "url": "https://github.com/acme/widgets/pull/2", "cells": {
            "number": 2, "title": "Pull 2", "author": "octocat",
            "assignees": ["hubot", "octocat"], "draft": "Ready",
            "review": "Approved", "checks": "Passing", "updated": "2026-12-01T11:00:00Z",
            "link": "https://github.com/acme/widgets/pull/2"}})
    );
    let column = |id: &str| -> Vec<&str> {
        valid
            .records
            .iter()
            .map(|r| r["cells"][id].as_str().unwrap())
            .collect()
    };
    assert_eq!(
        column("draft"),
        ["Draft", "Ready", "Ready", "Ready", "Ready", "Ready", "Ready", "Ready"]
    );
    assert_eq!(
        column("review"),
        [
            "None",
            "Approved",
            "Changes requested",
            "Review required",
            "None",
            "None",
            "None",
            "None"
        ]
    );
    assert_eq!(
        column("checks"),
        ["None", "Passing", "Failing", "Pending", "Pending", "Failing", "Failing", "Passing"]
    );
}

/// The Checks word for one pull request's rollup, classified as `gh pr checks` does.
#[tokio::test]
async fn the_checks_rollup_passes_only_known_passing_states() {
    let missing_conclusion = json!({"__typename": "CheckRun", "name": "x", "status": "COMPLETED"});
    let no_state = json!({"__typename": "StatusContext", "context": "ci"});
    let cases = [
        (json!([]), "None"),
        (json!(null), "None"),
        (
            json!([
                check_run("COMPLETED", "SUCCESS"),
                check_run("COMPLETED", "NEUTRAL"),
                check_run("COMPLETED", "SKIPPED"),
                status_context("SUCCESS")
            ]),
            "Passing",
        ),
        (json!([check_run("COMPLETED", "STALE")]), "Pending"),
        (json!([check_run("COMPLETED", "SOMETHING_NEW")]), "Pending"),
        (json!([check_run("COMPLETED", "")]), "Pending"),
        (json!([missing_conclusion]), "Pending"),
        (json!([no_state]), "Pending"),
        (json!([status_context("EXPECTED")]), "Pending"),
        (json!([check_run("WAITING", "")]), "Pending"),
        (
            json!([
                check_run("COMPLETED", "SUCCESS"),
                check_run("COMPLETED", "STALE")
            ]),
            "Pending",
        ),
        (
            json!([
                check_run("COMPLETED", "STALE"),
                check_run("COMPLETED", "FAILURE")
            ]),
            "Failing",
        ),
        (json!([check_run("COMPLETED", "TIMED_OUT")]), "Failing"),
        (
            json!([check_run("COMPLETED", "ACTION_REQUIRED")]),
            "Failing",
        ),
        (
            json!([check_run("COMPLETED", "STARTUP_FAILURE")]),
            "Failing",
        ),
        (json!([status_context("FAILURE")]), "Failing"),
        (json!([null, check_run("COMPLETED", "SUCCESS")]), "Passing"),
    ];
    let prs: Vec<Value> = cases
        .iter()
        .enumerate()
        .map(|(n, (rollup, _))| pull(n as u64 + 1, false, "", rollup.clone()))
        .collect();
    let (report, _) = run_panel(
        "pull-requests",
        json!({}),
        gh_json("github-prs", &json!(prs)),
    )
    .await;
    let valid = valid_of(report);
    for ((rollup, word), record) in cases.iter().zip(&valid.records) {
        assert_eq!(record["cells"]["checks"], *word, "{rollup}");
    }
    assert_eq!(valid.records.len(), cases.len());
}

#[tokio::test]
async fn the_action_runs_loader_makes_rows_from_gh_run_list() {
    let gh = json!([
        workflow_run(46_973_508_158, "queued", "", "0001-01-01T00:00:00Z"),
        workflow_run(2, "in_progress", "", "2026-12-01T12:00:00Z"),
        workflow_run(3, "completed", "success", "2026-12-01T11:00:00Z"),
        workflow_run(4, "completed", "timed_out", "2026-12-01T10:00:00Z"),
    ]);
    let (report, calls) = run_panel("action-runs", json!({}), gh_json("github-runs", &gh)).await;
    assert_eq!(calls, [("github-runs".to_owned(), None)]);
    let valid = valid_of(report);
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    assert_eq!(
        valid.records[0],
        json!({"key": "run-46973508158",
            "url": "https://github.com/acme/widgets/actions/runs/46973508158", "cells": {
            "workflow": "verify", "branch": "main", "event": "push", "status": "Queued",
            "started": null,
            "link": "https://github.com/acme/widgets/actions/runs/46973508158"}})
    );
    let statuses: Vec<&str> = valid
        .records
        .iter()
        .map(|r| r["cells"]["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["Queued", "In progress", "Success", "Timed out"]);
    assert_eq!(valid.records[2]["cells"]["started"], "2026-12-01T11:00:00Z");
}

#[tokio::test]
async fn an_empty_list_is_a_complete_result_with_no_rows() {
    for (panel, label) in [
        ("issues", "github-issues"),
        ("pull-requests", "github-prs"),
        ("action-runs", "github-runs"),
    ] {
        let (report, _) = run_panel(panel, json!({}), gh_json(label, &json!([]))).await;
        let valid = valid_of(report);
        assert_eq!(valid.outcome(), ResultOutcome::Complete, "{panel}");
        assert!(
            valid.records.is_empty() && valid.errors.is_empty(),
            "{panel}"
        );
    }
}

#[tokio::test]
async fn a_repo_uses_the_repo_entry_and_an_empty_one_the_space_folder() {
    for (panel, label) in [
        ("issues", "github-issues"),
        ("pull-requests", "github-prs"),
        ("action-runs", "github-runs"),
    ] {
        let repo_label = format!("{label}-repo");
        let (report, calls) = run_panel(
            panel,
            json!({"repo": "acme/widgets"}),
            gh_json(&repo_label, &json!([])),
        )
        .await;
        assert!(matches!(report, RunReport::Valid(_)), "{panel}");
        assert_eq!(
            calls,
            [(repo_label, Some(json!({"repo": "acme/widgets"})))],
            "{panel}"
        );
        let (_, calls) = run_panel(panel, json!({"repo": ""}), gh_json(label, &json!([]))).await;
        assert_eq!(calls, [(label.to_owned(), None)], "{panel}");
    }
}

/// Each assignee form, with and without a repository: the entry the loader calls and its slots.
#[tokio::test]
async fn an_assignee_picks_the_assigned_or_unassigned_entry() {
    for (panel, base) in [("issues", "github-issues"), ("pull-requests", "github-prs")] {
        let cases = [
            (json!({}), base.to_owned(), None),
            (json!({"assignee": ""}), base.to_owned(), None),
            (
                json!({"assignee": "@me"}),
                format!("{base}-assigned"),
                Some(json!({"assignee": "@me"})),
            ),
            (
                json!({"assignee": "octocat"}),
                format!("{base}-assigned"),
                Some(json!({"assignee": "octocat"})),
            ),
            (
                json!({"assignee": "none"}),
                format!("{base}-unassigned"),
                None,
            ),
            (
                json!({"assignee": "", "repo": "acme/widgets"}),
                format!("{base}-repo"),
                Some(json!({"repo": "acme/widgets"})),
            ),
            (
                json!({"assignee": "@me", "repo": "acme/widgets"}),
                format!("{base}-assigned-repo"),
                Some(json!({"assignee": "@me", "repo": "acme/widgets"})),
            ),
            (
                json!({"assignee": "octocat", "repo": "acme/widgets"}),
                format!("{base}-assigned-repo"),
                Some(json!({"assignee": "octocat", "repo": "acme/widgets"})),
            ),
            (
                json!({"assignee": "none", "repo": "acme/widgets"}),
                format!("{base}-unassigned-repo"),
                Some(json!({"repo": "acme/widgets"})),
            ),
        ];
        for (params, label, slots) in cases {
            let (report, calls) =
                run_panel(panel, params.clone(), gh_json(&label, &json!([]))).await;
            let valid = valid_of(report);
            assert_eq!(
                valid.outcome(),
                ResultOutcome::Complete,
                "{panel}: {params}"
            );
            assert_eq!(calls, [(label, slots)], "{panel}: {params}");
        }
    }
    // gh's filtered answer is shown as it comes: an unassigned item has no assignee tags.
    let gh = json!([{"number": 3, "title": "Free", "labels": [], "assignees": [],
                     "updatedAt": "2026-12-02T09:30:00Z",
                     "url": "https://github.com/acme/widgets/issues/3"}]);
    let (report, _) = run_panel(
        "issues",
        json!({"assignee": "none"}),
        gh_json("github-issues-unassigned", &gh),
    )
    .await;
    let valid = valid_of(report);
    assert_eq!(valid.records.len(), 1);
    assert_eq!(valid.records[0]["cells"]["assignees"], json!([]));
    let mut mine = pull(9, false, "", json!([]));
    mine["assignees"] = json!([{"login": "octocat"}]);
    let (report, _) = run_panel(
        "pull-requests",
        json!({"assignee": "@me"}),
        gh_json("github-prs-assigned", &json!([mine])),
    )
    .await;
    let valid = valid_of(report);
    assert_eq!(valid.records[0]["cells"]["assignees"], json!(["octocat"]));
}

/// The action-runs entries take no assignee: whatever assignee the params hold, its loader calls
/// github-runs, or github-runs-repo with a repository, never an -assigned or -unassigned label
/// the plugin doesn't ship.
#[tokio::test]
async fn action_runs_has_no_assignee_form() {
    let cases = [
        (json!({"repo": ""}), "github-runs", None),
        (json!({"assignee": "@me"}), "github-runs", None),
        (json!({"assignee": "octocat"}), "github-runs", None),
        (json!({"assignee": "none"}), "github-runs", None),
        (
            json!({"repo": "acme/widgets", "assignee": "@me"}),
            "github-runs-repo",
            Some(json!({"repo": "acme/widgets"})),
        ),
        (
            json!({"repo": "acme/widgets", "assignee": "none"}),
            "github-runs-repo",
            Some(json!({"repo": "acme/widgets"})),
        ),
    ];
    let manifest = manifest();
    for (params, label, slots) in cases {
        assert!(manifest.capabilities.iter().any(|c| c == label));
        let (report, calls) =
            run_panel("action-runs", params.clone(), gh_json(label, &json!([]))).await;
        assert!(matches!(report, RunReport::Valid(_)), "{params}");
        assert_eq!(calls, [(label.to_owned(), slots)], "{params}");
    }
}

/// 50 items (the entries' `--limit`) at the most each field can hold on GitHub, and past it:
/// long titles, 20 labels of 80 characters, multi-byte text and control characters.
#[tokio::test]
async fn fifty_oversized_items_stay_within_the_caps() {
    let long = "\u{1F41B}é\"\\\u{1}".repeat(300);
    let issues: Vec<Value> = (1..=50)
        .map(|n| {
            let mut one = issue(n);
            one["title"] = json!(long);
            one["labels"] = (0..20)
                .map(|l| json!({"name": format!("{l}{}", "\u{1F3F7}".repeat(80))}))
                .collect();
            one["assignees"] = (0..20)
                .map(|a| json!({"login": format!("user{a}")}))
                .collect();
            one
        })
        .collect();
    let (report, _) = run_panel(
        "issues",
        json!({}),
        gh_json("github-issues", &json!(issues)),
    )
    .await;
    let valid = valid_of(report);
    assert_eq!(valid.records.len(), 50);
    assert_within_caps(&valid);
    let cells = &valid.records[0]["cells"];
    let labels = cells["labels"].as_array().unwrap();
    assert_eq!(labels.len(), TAGS_MAX);
    for label in labels {
        let text = label.as_str().unwrap();
        assert!(
            text.len() <= TAG_MAX_BYTES && text.ends_with('\u{2026}'),
            "{text}"
        );
    }
    assert_eq!(cells["assignees"].as_array().unwrap().len(), TAGS_MAX);
    assert!(cells["title"].as_str().unwrap().ends_with('\u{2026}'));

    let pulls: Vec<Value> = (1..=50)
        .map(|n| {
            let mut one = pull(
                n,
                false,
                "APPROVED",
                json!((0..40)
                    .map(|_| check_run("COMPLETED", "SUCCESS"))
                    .collect::<Vec<_>>()),
            );
            one["title"] = json!(long);
            one["assignees"] = (0..20)
                .map(|a| json!({"login": format!("{a}{}", "x".repeat(80))}))
                .collect();
            one
        })
        .collect();
    let (report, _) = run_panel(
        "pull-requests",
        json!({}),
        gh_json("github-prs", &json!(pulls)),
    )
    .await;
    let valid = valid_of(report);
    assert_eq!(valid.records.len(), 50);
    assert_within_caps(&valid);
    let assignees = valid.records[0]["cells"]["assignees"].as_array().unwrap();
    assert_eq!(assignees.len(), TAGS_MAX);
    assert!(assignees
        .iter()
        .all(|tag| tag.as_str().unwrap().len() <= TAG_MAX_BYTES));

    let runs: Vec<Value> = (1..=50)
        .map(|n| {
            let mut one = workflow_run(n, "completed", "success", "2026-12-01T10:00:00Z");
            one["workflowName"] = json!(long);
            one["headBranch"] = json!("b".repeat(300));
            one
        })
        .collect();
    let (report, _) = run_panel(
        "action-runs",
        json!({}),
        gh_json("github-runs", &json!(runs)),
    )
    .await;
    let valid = valid_of(report);
    assert_eq!(valid.records.len(), 50);
    assert_within_caps(&valid);
}

/// A failed gh call is one error and no records: the daemon reports `empty_with_errors`, and
/// the panel keeps its last good result.
#[tokio::test]
async fn a_gh_failure_is_the_contracts_error_not_a_crash() {
    let cases = [
        (
            CliErrorCode::SourceFailed,
            "the command exited with status 4",
            "auth_required",
            "gh isn't signed in to GitHub on this host: run gh auth login",
        ),
        (
            CliErrorCode::SourceFailed,
            "the command exited with status 1",
            "source_failed",
            "the space's folder is a GitHub repository",
        ),
        (
            CliErrorCode::SourceFailed,
            "the command couldn't be started",
            "source_failed",
            "gh couldn't be started",
        ),
        (
            CliErrorCode::SourceFailed,
            "the output isn't valid JSON",
            "source_failed",
            "gh failed",
        ),
        (
            CliErrorCode::SourceTimeout,
            "the command timed out",
            "source_timeout",
            "gh didn't answer in time",
        ),
        (
            CliErrorCode::RateLimited,
            "the source is backing off",
            "rate_limited",
            "backoff",
        ),
        (
            CliErrorCode::BadArgs,
            "repo doesn't match its pattern",
            "source_failed",
            "isn't owner/name",
        ),
    ];
    for panel in PANELS {
        let label = match panel {
            "issues" => "github-issues",
            "pull-requests" => "github-prs",
            _ => "github-runs",
        };
        for (cli_code, said, code, phrase) in cases {
            let (report, _) = run_panel(panel, json!({}), refused(label, cli_code, said)).await;
            let valid = valid_of(report);
            assert_eq!(
                valid.outcome(),
                ResultOutcome::EmptyWithErrors,
                "{panel}: {said}"
            );
            assert!(valid.records.is_empty());
            let [error] = valid.errors.as_slice() else {
                panic!("{panel}: one error, got {:?}", valid.errors);
            };
            assert_eq!(error["source"], label, "{panel}: {said}");
            assert_eq!(error["code"], code, "{panel}: {said}");
            let message = error["message"].as_str().unwrap();
            assert!(message.contains(phrase), "{panel}: {message}");
            assert!(
                message.contains(said),
                "{panel}: the daemon's own words: {message}"
            );
        }

        let (report, _) =
            run_panel(panel, json!({}), gh_json(label, &json!({"not": "a list"}))).await;
        let valid = valid_of(report);
        assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors, "{panel}");
        assert_eq!(valid.errors[0]["code"], "source_failed");
    }
}

#[tokio::test]
async fn an_unapproved_entry_fails_the_run_with_not_approved() {
    for panel in PANELS {
        let (report, _) = run_panel(panel, json!({}), CliAnswer::denied()).await;
        match report {
            RunReport::Failed(failure) => {
                assert_eq!(failure.code, RunErrorCode::NotApproved, "{panel}")
            }
            RunReport::Valid(valid) => panic!("{panel}: expected not_approved, got {valid:?}"),
        }
    }
}

// --- The README's allowlist entries.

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

#[test]
fn the_readme_allowlist_entries_parse_and_match_the_manifest() {
    let text = readme_settings();
    let settings = parse_host_settings(&text).expect("the README's entries parse as settings.json");
    let manifest = manifest();
    let entries = settings.entries();
    let labels: BTreeSet<&str> = entries.iter().map(|e| e.label.as_str()).collect();
    let declared: BTreeSet<&str> = manifest.capabilities.iter().map(String::as_str).collect();
    assert_eq!(
        labels, declared,
        "the entries are the plugin's capabilities"
    );

    let pattern_of = |panel: &str, param: &str| {
        manifest.panels[panel].params.properties[param]
            .pattern
            .as_ref()
            .unwrap()
            .text
            .clone()
    };
    let repo_pattern = pattern_of("issues", "repo");
    let assignee_pattern = pattern_of("issues", "assignee");
    assert_eq!(pattern_of("pull-requests", "assignee"), assignee_pattern);
    // Each base entry's words once the filter and --repo pairs are taken out: every form of a
    // base asks gh for the same thing.
    let mut cores: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for entry in entries {
        let label = entry.label.as_str();
        assert_eq!(entry.program, "/opt/homebrew/bin/gh", "{label}");
        assert_eq!(entry.output, Some(OutputFormat::Json), "{label}");
        let words: Vec<String> = entry
            .args
            .iter()
            .map(|word| match word {
                ArgWord::Literal(text) => text.clone(),
                ArgWord::Slot(name) => format!("{{{name}}}"),
            })
            .collect();
        let at = |flag: &str| {
            let i = words.iter().position(|w| w == flag);
            i.map(|i| words[i + 1].clone())
        };
        assert_eq!(at("--limit").as_deref(), Some("50"), "{label}");
        let (rest, with_repo) = match label.strip_suffix("-repo") {
            Some(rest) => (rest, true),
            None => (label, false),
        };
        let (base, filter) = if let Some(base) = rest.strip_suffix("-unassigned") {
            (base, "unassigned")
        } else if let Some(base) = rest.strip_suffix("-assigned") {
            (base, "assigned")
        } else {
            (rest, "anyone")
        };
        let (command, state) = match base {
            "github-issues" => (["issue", "list"], Some("open")),
            "github-prs" => (["pr", "list"], Some("open")),
            "github-runs" => (["run", "list"], None),
            other => panic!("an unexpected label {other}"),
        };
        assert_eq!(words[..2], command, "{label}: the subcommand");
        assert_eq!(at("--state").as_deref(), state, "{label}");
        assert!(at("--json").is_some(), "{label} asks for --json");

        let mut slots = BTreeSet::new();
        if with_repo {
            assert_eq!(at("--repo").as_deref(), Some("{repo}"), "{label}");
            let Some(Slot::String(pattern)) = entry.slots.get("repo") else {
                panic!("{label}: a string repo slot");
            };
            assert_eq!(
                format!("^(|{})$", pattern.text()),
                repo_pattern,
                "{label}: the slot takes what the repo parameter takes, but empty"
            );
            slots.insert("repo");
        } else {
            assert!(at("--repo").is_none(), "{label} runs in the space's folder");
        }
        match filter {
            "assigned" => {
                assert_eq!(at("--assignee").as_deref(), Some("{assignee}"), "{label}");
                assert!(at("--search").is_none(), "{label}");
                let Some(Slot::String(pattern)) = entry.slots.get("assignee") else {
                    panic!("{label}: a string assignee slot");
                };
                assert_eq!(
                    format!("^(|none|{})$", pattern.text()),
                    assignee_pattern,
                    "{label}: the slot takes what the assignee parameter takes, but empty and none"
                );
                slots.insert("assignee");
            }
            "unassigned" => {
                assert_eq!(at("--search").as_deref(), Some("no:assignee"), "{label}");
                assert!(at("--assignee").is_none(), "{label}");
            }
            _ => {
                assert!(at("--search").is_none(), "{label}");
                assert!(at("--assignee").is_none(), "{label}");
            }
        }
        let names: BTreeSet<&str> = entry.slots.keys().map(String::as_str).collect();
        assert_eq!(names, slots, "{label}: its slots");

        let mut core = Vec::new();
        let mut i = 0;
        while i < words.len() {
            match words[i].as_str() {
                "--repo" | "--assignee" | "--search" => i += 2,
                word => {
                    core.push(word.to_owned());
                    i += 1;
                }
            }
        }
        match cores.get(base) {
            Some(first) => assert_eq!(&core, first, "{label} asks for what {base} does"),
            None => {
                cores.insert(base, core);
            }
        }
    }
    let fields_of = |base: &str| {
        let core = &cores[base];
        let i = core.iter().position(|w| w == "--json").unwrap();
        core[i + 1].clone()
    };
    assert_eq!(
        fields_of("github-issues"),
        "number,title,labels,assignees,updatedAt,url"
    );
    assert_eq!(
        fields_of("github-prs"),
        "number,title,author,assignees,isDraft,reviewDecision,statusCheckRollup,updatedAt,url"
    );
    assert_eq!(
        fields_of("github-runs"),
        "databaseId,workflowName,headBranch,event,status,conclusion,startedAt,url"
    );
}

/// The README's assignee slot takes `@me` and logins, and refuses an empty value, a flag, a
/// search qualifier, a space or a newline, before gh runs.
#[test]
fn the_assignee_slot_takes_every_value_the_loader_sends() {
    let settings = parse_host_settings(&readme_settings()).unwrap();
    for entry in settings.entries() {
        let Some(Slot::String(pattern)) = entry.slots.get("assignee") else {
            continue;
        };
        for good in ["@me", "octocat", "a", "a-b", &"z".repeat(39)] {
            assert!(pattern.matches_whole(good), "{}: {good}", entry.label);
        }
        for bad in ["", "-a", "@me x", "x\n", "no:assignee", &"z".repeat(40)] {
            assert!(!pattern.matches_whole(bad), "{}: {bad:?}", entry.label);
        }
    }
}

/// Release 1.0.0's six entries, by label, with the definition hash each had.
const RELEASE_1_0_0: [(&str, &str); 6] = [
    (
        "github-issues",
        "1f979f869a50b047fb1ab97fc16f28a2e88a6b71fe03eced17f1e8c04e990117",
    ),
    (
        "github-issues-repo",
        "3d2f78114d11d5f20664318f9a24bf7996ec16c839577c70802f9637f6df89ee",
    ),
    (
        "github-prs",
        "69bb7aa120b51b4dee9ee343b64a8494cedf6d9259ede58464b43bc870b073e8",
    ),
    (
        "github-prs-repo",
        "fb5402ec4cdc5e40410c65adc005c4e80ef4dade24b98cdd0a5f1a6d9038125a",
    ),
    (
        "github-runs",
        "bc5b9a5296b9f5867b5e8e748c0c177bf98568f6d9d983a3ebabd0c0f7fab732",
    ),
    (
        "github-runs-repo",
        "cfdd0257b200dbf8e24ae776f26b97c873aac23cc5204d7829c2023363f0ce4d",
    ),
];

/// The labels in backticks on the README's upgrade bullet that starts with `**<word>**`.
fn upgrade_labels(word: &str) -> BTreeSet<String> {
    let readme = file_text("README.md");
    let start = readme
        .find("## Upgrading from 1.0.0\n")
        .expect("the README has an upgrade section");
    let section = &readme[start..];
    let end = section[3..]
        .find("\n## ")
        .map_or(section.len(), |at| at + 3);
    let bullet = format!("- **{word}** ");
    let line = section[..end]
        .lines()
        .find(|line| line.starts_with(&bullet))
        .unwrap_or_else(|| panic!("the upgrade section has a {word} bullet"));
    line.split('`')
        .skip(1)
        .step_by(2)
        .filter(|word| word.starts_with("github-"))
        .map(str::to_owned)
        .collect()
}

/// A fresh install pastes the README's list as is, so it holds each label once. An upgrade from
/// 1.0.0 merges by label: the README keeps the entries whose definitions are unchanged, replaces
/// the changed ones and adds only the new ones, which together are the fourteen capabilities.
#[test]
fn the_readme_gives_one_list_and_one_upgrade_by_label() {
    let settings = parse_host_settings(&readme_settings()).unwrap();
    let entries = settings.entries();
    let labels: BTreeSet<&str> = entries.iter().map(|e| e.label.as_str()).collect();
    assert_eq!(entries.len(), 14);
    assert_eq!(labels.len(), entries.len(), "no label repeats");

    let keep = upgrade_labels("Keep");
    let replace = upgrade_labels("Replace");
    let add = upgrade_labels("Add");
    let old: BTreeMap<&str, &str> = RELEASE_1_0_0.into_iter().collect();
    for label in &keep {
        let entry = entries.iter().find(|e| e.label == *label).unwrap();
        assert_eq!(
            Some(&entry.definition_hash.as_str()),
            old.get(label.as_str()),
            "{label} is kept, so its 1.0.0 approval must still hold"
        );
    }
    for label in &replace {
        let entry = entries.iter().find(|e| e.label == *label).unwrap();
        let was = old
            .get(label.as_str())
            .expect("a replaced entry existed in 1.0.0");
        assert_ne!(
            entry.definition_hash, *was,
            "{label} changed, so it is replaced"
        );
    }
    for label in &add {
        assert!(!old.contains_key(label.as_str()), "{label} is new");
    }
    let old_labels: BTreeSet<String> = old.keys().map(|l| (*l).to_owned()).collect();
    assert_eq!(&keep | &replace, old_labels, "keep and replace cover 1.0.0");
    assert!(keep.is_disjoint(&replace) && add.is_disjoint(&(&keep | &replace)));
    let all: BTreeSet<String> = labels.iter().map(|l| (*l).to_owned()).collect();
    assert_eq!(
        &(&keep | &replace) | &add,
        all,
        "the upgrade ends with the fresh list"
    );
    assert_eq!((keep.len(), replace.len(), add.len()), (4, 2, 8));
}

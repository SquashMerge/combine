#![cfg(feature = "test-support")]
//! The shipped GitHub plugin through the real store, loader engine and result checks.
//! CLI answers are scripted or supplied by local stand-ins: nothing here runs `gh`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use combine_protocol::HostId;
use combined::adapters::fs::{host_trust::FsHostTrust, project_dirs::FsProjectDirs};
use combined::adapters::loader::{LoaderLimits, QuickJsLoaderEngine};
use combined::adapters::sources::CliRunner;
use combined::core::{
    check_plugin, check_plugin_kinds, check_result, check_value, creation_approval,
    finish_scheduled_run, format_rfc3339_ms, kind_descriptor, panel_descriptor, resolve,
    resolve_panel_kinds, resolve_params, snippet_entry, ConnectionId, EventBus, ExecutionManifest,
    IdSource, KindIndex, LockInput, ManifestRead, NonNullSelectionValue, PagingMode, PanelFolder,
    PanelKinds, PanelRead, PanelStore, ParamLevel, ParamResolution, Problem, ProblemCode,
    RecordTypeRegistry, Resolved, ResultOutcome, ResultShape, RunDescriptor, RunFailure, RunOrder,
    RunReport, ScheduledPreparation, Scheduler, SchedulerEffect, SchedulerSettings,
    SelectionOperation, SelectionStore, SettingsInput, SourceBroker, SourceParts, TrustView,
    ValidResult, PANEL_FILE, RECORD_MAX_BYTES, RESULT_MAX_BYTES, SNIPPET_SOURCE,
};
use combined::model::{
    check_loader_files, parse_host_settings, parse_plugin_lock, parse_plugin_manifest,
    parse_space_settings, plugin_hash, ArgWord, ContentHash, EntryState, Millis, Origin,
    OutputFormat, ParamKind, PluginInstall, PluginManifest, PluginRef, RefreshPolicy, Scope,
    SelectionContext, Slot, SourceMode, SpaceFile, SpaceId, TrustFile, ValueApproval,
};
use combined::ports::{
    CliAnswer, CliCall, CliErrorCode, CliSources, CliValue, DirListing, EntryKind, HostTrust,
    HostTrustSnapshot, ListedEntry, LoaderEngine, LoaderEvents, LoaderOutput, LoaderPreflight,
    LoaderRequest, LoaderRun, LoaderView, LoaderViewVerdict, PageContext, RunErrorCode, RunFence,
    ScheduledLoaderRequest, ScheduledViewOutcome, SourceCatalog, TraceOutcome, WallClock,
};
use combined::testing::{
    approve_all, write_executable, FakeSourceRunner, FixedSettings, NoMcpRunner, ShortTempDir,
};
use combined::wiring::clock::MonotonicClock;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const NOW: u64 = 1_800_000_000_000;
const SPACE: &str = "/work/space";
const DETAIL_PANEL: &str = "issue-detail";
const DETAIL_SOURCE: &str = "github-issue-detail";
const DETAIL_TYPE: &str = "combine/issue_detail@1";
const DETAIL_FIELDS: &str = "number,title,state,assignees,labels,updatedAt,url,body,comments";
const PR_DETAIL_FIELDS: &str = "number,title,state,isDraft,author,url,headRefName,baseRefName,updatedAt,assignees,reviewDecision,statusCheckRollup,additions,deletions,body,comments";
const CHECK_FIELDS: &str = "name,state,link,startedAt,completedAt,bucket";
const PR_DETAIL: PrFill = PrFill {
    panel: "pr-detail",
    title: "Pull request detail",
    source: "github-pr-detail",
    record: "combine/pull_request_detail@1",
    command: ["view", "--json", PR_DETAIL_FIELDS],
    output: OutputFormat::Json,
};
const CHECKS: PrFill = PrFill {
    panel: "checks",
    title: "Checks",
    source: "github-pr-checks",
    record: "combine/check@1",
    command: ["checks", "--json", CHECK_FIELDS],
    output: OutputFormat::Json,
};
const DIFF: PrFill = PrFill {
    panel: "diff",
    title: "Diff",
    source: "github-pr-diff",
    record: "combine/diff@1",
    command: ["diff", "--color", "never"],
    output: OutputFormat::Text,
};
const REVIEW_SOURCE: &str = "github-pr-review";
const FILES_SOURCE: &str = "github-pr-files";
const BRANCH_SOURCE: &str = "github-branch-pr";
const PR_FILLS: [PrFill; 3] = [PR_DETAIL, CHECKS, DIFF];
const G1_README: &str = include_str!("fixtures/github-g1/README.md");
const ISSUES: List = List {
    panel: "issues",
    label: "github-issues",
    kind: "combine@1/issue-list",
    record: "combine/issue@1",
    selection: "selected_issue",
    item: issue,
};
const PRS: List = List {
    panel: "pull-requests",
    label: "github-prs",
    kind: "combine@1/pr-list",
    record: "combine/pull_request@1",
    selection: "selected_pr",
    item: pull,
};
const LISTS: [List; 2] = [ISSUES, PRS];
const PANELS: [&str; 3] = ["action-runs", ISSUES.panel, PRS.panel];
const REPO_PATTERN: &str = r"[A-Za-z0-9][A-Za-z0-9-]{0,38}/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\.\.[A-Za-z0-9._-]{1,98})";
const ASSIGNEE_PATTERN: &str = r"@me|[A-Za-z0-9][A-Za-z0-9-]{0,38}";
const PAGE_PARAMS: [(&str, Option<&str>); 3] = [
    ("page_size", None),
    ("github_page_size", Some("github.page_size")),
    ("shared_page_size", Some("paging.page_size")),
];

#[derive(Clone, Copy)]
struct List {
    panel: &'static str,
    label: &'static str,
    kind: &'static str,
    record: &'static str,
    selection: &'static str,
    item: fn(u64) -> Value,
}

#[derive(Clone, Copy)]
struct PrFill {
    panel: &'static str,
    title: &'static str,
    source: &'static str,
    record: &'static str,
    command: [&'static str; 3],
    output: OutputFormat,
}

fn plugin_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/github")
}

fn file_text(name: &str) -> String {
    fs::read_to_string(plugin_dir().join(name)).expect("a shipped plugin file")
}

fn readme_settings() -> String {
    allowlist(&file_text("README.md")).to_owned()
}

fn allowlist(readme: &str) -> &str {
    let (_, block) = readme.split_once("```json\n").unwrap();
    let (settings, rest) = block.split_once("```").unwrap();
    assert!(!rest.contains("```json\n"), "one pasteable allowlist");
    settings
}

const CLI_BASES: [(&str, &str, &[&str]); 3] = [
    (ISSUES.panel, ISSUES.label, &[
        "issue", "list", "--state", "open", "--limit", "{limit}", "--json",
        "number,title,state,labels,assignees,updatedAt,url",
    ]),
    (PRS.panel, PRS.label, &[
        "pr", "list", "--state", "open", "--limit", "{limit}", "--json",
        "number,title,state,author,assignees,isDraft,reviewDecision,statusCheckRollup,headRefName,baseRefName,updatedAt,url",
    ]),
    ("action-runs", "github-runs", &[
        "run", "list", "--limit", "50", "--json",
        "databaseId,workflowName,headBranch,event,status,conclusion,startedAt,url",
    ]),
];
const FILTERS: [(&str, &[&str]); 3] = [
    ("", &[]),
    ("-assigned", &["--assignee", "{assignee}"]),
    ("-unassigned", &["--search", "no:assignee"]),
];

#[test]
fn github_allowlist_preserves_g1_and_resolves_the_detail_entry() {
    let old = parse_host_settings(allowlist(G1_README)).unwrap();
    let settings = parse_host_settings(&readme_settings()).unwrap();
    let mut found = BTreeSet::new();
    for (panel, base, words) in CLI_BASES {
        let paged = panel != "action-runs";
        let filters = if paged { &FILTERS[..] } else { &FILTERS[..1] };
        for &(filter, suffix) in filters {
            for with_repo in [false, true] {
                let repo_suffix = if with_repo { "-repo" } else { "" };
                let label = format!("{base}{filter}{repo_suffix}");
                let entry = settings.entry(&label).unwrap();
                assert_eq!(Some(entry), old.entry(&label), "{label}");
                found.insert(label.clone());
                let mut argv = words.to_vec();
                argv.extend_from_slice(suffix);
                if with_repo {
                    argv.extend(["--repo", "{repo}"]);
                }
                let template: Vec<_> = argv
                    .iter()
                    .map(|word| {
                        if let Some(name) = word
                            .strip_prefix('{')
                            .and_then(|word| word.strip_suffix('}'))
                        {
                            ArgWord::Slot(name.to_owned())
                        } else {
                            ArgWord::Literal((*word).to_owned())
                        }
                    })
                    .collect();
                assert_eq!(entry.args, template, "{label}");
                assert_eq!(entry.program, "/opt/homebrew/bin/gh");
                assert_eq!(entry.output, Some(OutputFormat::Json));
                assert_eq!(entry.timeout_ms, Some(8000));
                assert!(entry.env.is_empty());
                assert!(entry.mode.is_none() && entry.ttl_ms.is_none());
                let mut slots = json!({});
                if paged {
                    assert_eq!(entry.slots["limit"], Slot::Integer { min: 1, max: 200 });
                    slots["limit"] = json!(20);
                }
                if with_repo {
                    let Slot::String(pattern) = &entry.slots["repo"] else {
                        panic!("{label}: repo slot type");
                    };
                    assert_eq!(pattern.text(), REPO_PATTERN, "{label}");
                    slots["repo"] = json!("Acme/Widgets");
                }
                if filter == "-assigned" {
                    let Slot::String(pattern) = &entry.slots["assignee"] else {
                        panic!("{label}: assignee slot type");
                    };
                    assert_eq!(pattern.text(), ASSIGNEE_PATTERN, "{label}");
                    slots["assignee"] = json!("@me");
                }
                assert_eq!(entry.slots.len(), slots.as_object().unwrap().len());
                let resolves = |slots: &Value| entry.resolve(Some(&slots.to_string()));
                let expected = |slots: &Value| {
                    argv.iter()
                        .map(|&word| match word {
                            "{limit}" => slots["limit"].to_string(),
                            "{repo}" => slots["repo"].as_str().unwrap().to_owned(),
                            "{assignee}" => slots["assignee"].as_str().unwrap().to_owned(),
                            word => word.to_owned(),
                        })
                        .collect::<Vec<_>>()
                };
                if paged {
                    for limit in [1, 200] {
                        slots["limit"] = json!(limit);
                        assert_eq!(resolves(&slots).unwrap(), expected(&slots), "{label}");
                    }
                    for bad in [json!(0), json!(201), json!(1.5), json!("20")] {
                        slots["limit"] = bad;
                        assert!(resolves(&slots).is_err(), "{label}: {slots}");
                    }
                    slots.as_object_mut().unwrap().remove("limit");
                    assert!(resolves(&slots).is_err(), "{label}: missing limit");
                    slots["limit"] = json!(20);
                } else {
                    assert_eq!(resolves(&slots).unwrap(), expected(&slots), "{label}");
                    slots["limit"] = json!(50);
                    assert!(resolves(&slots).is_err(), "{label}: fixed limit");
                    slots.as_object_mut().unwrap().remove("limit");
                }
                if filter == "-assigned" {
                    for name in ["", "-a", "a b", "x\n", "no:assignee"] {
                        slots["assignee"] = json!(name);
                        assert!(resolves(&slots).is_err(), "{label}: {name:?}");
                    }
                    slots["assignee"] = json!("octocat");
                    assert_eq!(resolves(&slots).unwrap(), expected(&slots), "{label}");
                }
                if with_repo {
                    slots["repo"] = json!("");
                    assert!(resolves(&slots).is_err(), "{label}: empty repo slot");
                }
            }
        }
    }
    assert_eq!(old.entries().len(), 14);
    assert_eq!(found.len(), 14);
    assert_eq!(settings.entries().len(), 22);
    found.insert(DETAIL_SOURCE.to_owned());
    found.insert(REVIEW_SOURCE.to_owned());
    found.insert(FILES_SOURCE.to_owned());
    // The daemon calls it itself, and only as it was built to: see `snippet_wire.rs`.
    found.insert(SNIPPET_SOURCE.to_owned());
    let approved = parse_host_settings(&approve_all(allowlist(&file_text("README.md")))).unwrap();
    assert!(snippet_entry(&approved).is_some());
    let detail = settings.entry(DETAIL_SOURCE).unwrap();
    for fill in PR_FILLS {
        let entry = settings.entry(fill.source).unwrap();
        found.insert(fill.source.to_owned());
        let [command, flag, fields] = fill.command;
        assert_eq!(
            entry.args,
            [
                ArgWord::Literal("pr".into()),
                ArgWord::Literal(command.into()),
                ArgWord::Slot("number".into()),
                ArgWord::Literal(flag.into()),
                ArgWord::Literal(fields.into()),
                ArgWord::Literal("--repo".into()),
                ArgWord::Slot("repo".into()),
            ]
        );
        assert_eq!(entry.program, detail.program);
        assert_eq!(entry.slots, detail.slots);
        assert_eq!(entry.output, Some(fill.output));
        assert_eq!(entry.timeout_ms, Some(8000));
        assert_eq!(entry.ttl_ms, Some(0));
        assert!(entry.env.is_empty() && entry.mode.is_none());
        for number in [1, 2147483647] {
            let args = json!({"number": number, "repo": "github.com/Other/Widgets"});
            assert_eq!(
                entry.resolve(Some(&args.to_string())).unwrap(),
                [
                    "pr",
                    command,
                    &number.to_string(),
                    flag,
                    fields,
                    "--repo",
                    "github.com/Other/Widgets"
                ]
            );
        }
        for args in [
            json!({"number": 0, "repo": "github.com/other/widgets"}),
            json!({"number": 2147483648_u64, "repo": "github.com/other/widgets"}),
            json!({"number": "42", "repo": "github.com/other/widgets"}),
            json!({"number": 42, "repo": "other/widgets"}),
            json!({"number": 42, "repo": "github.com/other/widgets --flag"}),
        ] {
            assert!(entry.resolve(Some(&args.to_string())).is_err(), "{args}");
        }
    }
    let branch = settings.entry(BRANCH_SOURCE).unwrap();
    assert_eq!(
        branch.resolve(Some("{}")).unwrap(),
        ["pr", "status", "--json", "number,url,state"]
    );
    found.insert(BRANCH_SOURCE.to_owned());
    assert_eq!(
        found,
        manifest(&plugin_files())
            .capabilities
            .into_iter()
            .collect::<BTreeSet<_>>()
    );
    assert_detail_entry(detail);
}

fn assert_detail_entry(entry: &combined::model::CliEntry) {
    assert_eq!(entry.program, "/opt/homebrew/bin/gh");
    assert_eq!(
        entry.args,
        [
            ArgWord::Literal("issue".into()),
            ArgWord::Literal("view".into()),
            ArgWord::Slot("number".into()),
            ArgWord::Literal("--json".into()),
            ArgWord::Literal(DETAIL_FIELDS.into()),
            ArgWord::Literal("--repo".into()),
            ArgWord::Slot("repo".into()),
        ]
    );
    assert_eq!(entry.slots.len(), 2);
    assert_eq!(
        entry.slots["number"],
        Slot::Integer {
            min: 1,
            max: 2147483647
        }
    );
    let Slot::String(repo) = &entry.slots["repo"] else {
        panic!("expected string repo slot");
    };
    assert_eq!(repo.text(), format!(r"github\.com/{REPO_PATTERN}"));
    assert_eq!(entry.output, Some(OutputFormat::Json));
    assert_eq!(entry.timeout_ms, Some(8000));
    assert_eq!(entry.ttl_ms, Some(0));
    assert!(entry.mode.is_none() && entry.env.is_empty());
    assert_eq!(entry.mode_or_default(), SourceMode::Run);

    let resolve = |slots: Value| entry.resolve(Some(&slots.to_string()));
    for (number, repo) in [
        (1, "github.com/Acme/Widgets"),
        (2147483647, "github.com/owner/.github"),
    ] {
        assert_eq!(
            resolve(json!({"number":number, "repo":repo})).unwrap(),
            [
                "issue",
                "view",
                &number.to_string(),
                "--json",
                DETAIL_FIELDS,
                "--repo",
                repo
            ]
        );
    }
    for number in [json!(0), json!(2147483648_i64), json!(1.5), json!("42")] {
        assert!(resolve(json!({"number":number, "repo":"github.com/owner/repo"})).is_err());
    }
    for repo in [
        "owner/repo",
        "git.example.org/owner/repo",
        "github.com/owner/.",
        "github.com/owner/..",
        "--repo",
        "github.com/-owner/repo",
        "github.com/owner/-repo",
        "github.com/owner/repo/extra",
        "github.com/owner/repo ",
        "github.com/owner/repo\n",
    ] {
        assert!(
            resolve(json!({"number":1, "repo":repo})).is_err(),
            "{repo:?}"
        );
    }
    for bad in [
        json!({"number":1}),
        json!({"repo":"github.com/owner/repo"}),
        json!({"number":1,"repo":"github.com/owner/repo","extra":1}),
    ] {
        assert!(resolve(bad).is_err());
    }
    assert!(entry.resolve(None).is_err());
}

fn plugin_files() -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(plugin_dir())
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            assert!(entry.file_type().unwrap().is_file());
            let name = entry.file_name().into_string().unwrap();
            assert!(!name.starts_with('.'));
            (name, fs::read(entry.path()).unwrap())
        })
        .collect()
}

fn frozen_g1() -> BTreeMap<String, Vec<u8>> {
    let files: BTreeMap<_, _> = [
        ("README.md", G1_README.as_bytes().to_vec()),
        (
            "plugin.json",
            include_bytes!("fixtures/github-g1/plugin.json").to_vec(),
        ),
        (
            "action-runs.js",
            fs::read(plugin_dir().join("action-runs.js")).unwrap(),
        ),
        (
            "issues.js",
            fs::read(plugin_dir().join("issues.js")).unwrap(),
        ),
        (
            "pull-requests.js",
            fs::read(plugin_dir().join("pull-requests.js")).unwrap(),
        ),
    ]
    .into_iter()
    .map(|(name, bytes)| (name.to_owned(), bytes))
    .collect();
    let refs: Vec<_> = files
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    assert_eq!(
        plugin_hash(&refs),
        include_str!("fixtures/github-g1/plugin.sha256").trim()
    );
    files
}

fn manifest(files: &BTreeMap<String, Vec<u8>>) -> PluginManifest {
    let refs: Vec<_> = files
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    let manifest = parse_plugin_manifest(&files["plugin.json"]).unwrap();
    check_plugin(&manifest).unwrap();
    check_loader_files(&manifest, &refs).unwrap();
    check_plugin_kinds(&manifest, &refs).unwrap();
    manifest
}

fn install(files: BTreeMap<String, Vec<u8>>) -> HostTrustSnapshot {
    let manifest = manifest(&files);
    let refs: Vec<_> = files
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    let hash = plugin_hash(&refs);
    let config = ShortTempDir::new();
    let folder = config.path().join("plugins").join(&hash);
    fs::create_dir_all(&folder).unwrap();
    for (path, bytes) in files {
        fs::write(folder.join(path), bytes).unwrap();
    }
    let record = PluginInstall {
        scope: Scope::Host,
        name: "github".to_owned(),
        release: manifest.release,
        hash: hash.clone(),
        at_ms: 1,
    };
    let file = TrustFile::empty().with_install(record).unwrap();
    fs::write(config.path().join("trust.json"), file.encode()).unwrap();
    let snapshot = FsHostTrust::unwatched_checked(
        config.path(),
        Arc::new(|_: &str| {}),
        combined::wiring::loader::build_view_check(),
    )
    .current();
    let [installed] = snapshot.plugins.as_slice() else {
        panic!("expected one installed plugin: {:?}", snapshot.plugins);
    };
    let approved = installed
        .approved
        .as_ref()
        .expect("the store accepts GitHub");
    assert_eq!(approved.hash, hash);
    assert_eq!(approved.manifest, manifest);
    snapshot
}

#[test]
fn the_daemon_accepts_and_resolves_the_shipped_plugin() {
    let fixture = Fixture::new();
    let installed = &fixture.store.plugins[0];
    let manifest = &installed.approved.as_ref().unwrap().manifest;
    assert_eq!(manifest.name, "github");
    assert_eq!(manifest.release.to_string(), "2.5.0");
    assert!(manifest.kinds.is_empty());
    assert_eq!(
        manifest
            .panels
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "action-runs",
            "branch-review",
            "checks",
            "diff",
            DETAIL_PANEL,
            "issues",
            "pr-detail",
            "pull-requests"
        ]
    );
    assert_eq!(
        installed
            .approved
            .as_ref()
            .unwrap()
            .loaders
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "action-runs.js",
            "checks.js",
            "diff.js",
            "issue-detail.js",
            "issues.js",
            "pr-detail.js",
            "pull-requests.js"
        ]
    );
    for fill in PR_FILLS {
        let (resolved, kinds) = fixture.resolve(fill.panel).unwrap();
        let declaration = resolved.panel_type;
        assert_eq!(declaration.title, fill.title);
        assert_eq!(declaration.loader, format!("{}.js", fill.panel));
        assert_eq!(
            declaration.kind.as_ref().unwrap().to_string(),
            format!("combine@1/{}", fill.panel)
        );
        assert_eq!(declaration.refresh, RefreshPolicy::Interval { secs: 60 });
        assert!(declaration.params.required.is_empty() && declaration.params.properties.is_empty());
        assert!(
            declaration.produces.is_none()
                && declaration.reads.is_none()
                && declaration.paging.is_none()
        );
        assert_eq!(
            kinds.reads,
            [ManifestRead::Default {
                key: "selected_pr".to_owned()
            }]
        );
        let kind = kinds.filled.unwrap();
        assert_eq!(kind.record_type_name(), fill.record);
        if fill.panel == DIFF.panel {
            let paging = kind.paging().unwrap();
            assert_eq!(paging.mode, PagingMode::Append);
            assert_eq!(paging.key, "/path");
        } else {
            assert!(kind.paging().is_none());
        }
    }
    for panel in PANELS {
        let (resolved, kinds) = fixture.resolve(panel).unwrap();
        let declaration = resolved.panel_type;
        assert_eq!(declaration.loader, format!("{panel}.js"));
        assert_eq!(declaration.refresh, RefreshPolicy::Interval { secs: 60 });
        assert!(declaration.params.required.is_empty());
        assert!(declaration.paging.is_none());
        assert!(declaration.x_axis.is_none());
        assert!(declaration.reads.is_none());
        assert!(kinds.reads.is_empty());
        let params = &declaration.params.properties;
        let repo = &params["repo"];
        assert_eq!(repo.kind, ParamKind::String);
        assert_eq!(repo.setting.as_deref(), Some("github.repo"));
        assert_eq!(repo.max_length, Some(140));
        assert!(repo.default.is_none());
        assert_eq!(
            repo.pattern.as_ref().unwrap().text,
            format!("^(|{REPO_PATTERN})$")
        );
        assert!(check_value(repo, &json!("owner/.github")).is_ok());
        assert!(check_value(repo, &json!("owner/..")).is_err());

        if let Some(list) = LISTS.iter().find(|list| list.panel == panel) {
            assert_eq!(declaration.kind.as_ref().unwrap().to_string(), list.kind);
            assert!(declaration.produces.is_none());
            assert!(declaration.columns.is_none());
            let kind = kinds.filled.unwrap();
            assert_eq!(kind.record_type_name(), list.record);
            let selection = kind.selection().unwrap();
            assert_eq!(selection.sets(), Some(list.selection));
            assert_eq!(selection.value(), Some("/ref"));
            let paging = kind.paging().unwrap();
            assert_eq!(paging.mode, PagingMode::Snapshot);
            assert_eq!(paging.key, "/ref");
            let assignee = &params["assignee"];
            assert_eq!(assignee.kind, ParamKind::String);
            assert_eq!(assignee.setting.as_deref(), Some("github.assignee"));
            assert_eq!(assignee.max_length, Some(39));
            assert!(assignee.default.is_none());
            assert_eq!(
                assignee.pattern.as_ref().unwrap().text,
                format!("^(|none|{ASSIGNEE_PATTERN})$")
            );
            for (name, binding) in PAGE_PARAMS {
                let param = &params[name];
                assert_eq!(param.kind, ParamKind::Integer);
                assert_eq!(param.setting.as_deref(), binding);
                assert_eq!(param.minimum.as_ref().unwrap().as_u64(), Some(1));
                assert_eq!(param.maximum.as_ref().unwrap().as_u64(), Some(200));
                assert!(param.default.is_none());
            }
            if panel == ISSUES.panel {
                for (name, binding) in
                    [("jira_project", "jira.project"), ("jira_site", "jira.site")]
                {
                    let param = &params[name];
                    assert_eq!(param.kind, ParamKind::String);
                    assert_eq!(param.setting.as_deref(), Some(binding));
                    assert!(param.pattern.is_none());
                    assert!(param.default.is_none());
                    assert!(param.min_length.is_none() && param.max_length.is_none());
                }
                assert_eq!(params.len(), 7);
            } else {
                assert_eq!(params.len(), 5);
            }
        } else {
            assert!(kinds.filled.is_none());
            assert!(declaration.kind.is_none());
            assert_eq!(declaration.produces.as_deref(), Some("combine/row@1"));
            assert_eq!(params.len(), 1);
            assert_eq!(
                declaration.columns,
                Some(json!([
                    {"id":"workflow","label":"Workflow","type":"text"},
                    {"id":"branch","label":"Branch","type":"text"},
                    {"id":"event","label":"Event","type":"text"},
                    {"id":"status","label":"Status","type":"state"},
                    {"id":"started","label":"Started","type":"time"},
                    {"id":"link","label":"Link","type":"url"}
                ]))
            );
        }

        let old = PluginRef::parse(&format!("github@1/{panel}")).unwrap();
        assert_eq!(
            resolve(&old, SPACE, &fixture.store.plugins, &LockInput::Missing)
                .unwrap_err()
                .1
                .code,
            ProblemCode::PluginWrongMajor
        );
        let current = PluginRef::parse(&format!("github@2/{panel}")).unwrap();
        for (release, hash, matches) in [
            ("1.1.0", installed.install.hash.as_str(), false),
            ("2.1.0", installed.install.hash.as_str(), false),
            ("2.2.0", installed.install.hash.as_str(), false),
            ("2.2.1", installed.install.hash.as_str(), false),
            ("2.5.0", &"0".repeat(64), false),
            ("2.5.0", installed.install.hash.as_str(), true),
        ] {
            let pin =
                json!({"version": 1, "plugins": {"github": {"release": release, "hash": hash}}});
            let lock = parse_plugin_lock(pin.to_string().as_bytes()).unwrap();
            let result = resolve(
                &current,
                SPACE,
                &fixture.store.plugins,
                &LockInput::Loaded(&lock),
            );
            if matches {
                assert_eq!(result.unwrap().plugin.hash, hash);
            } else {
                assert_eq!(result.unwrap_err().1.code, ProblemCode::LockfileMismatch);
            }
        }
    }
}

#[test]
fn both_lists_carry_the_same_helpers() {
    let issues = file_text("issues.js");
    let prs = file_text("pull-requests.js");
    let marker = "// --- The same helpers in both list loaders";
    assert_eq!(
        issues.split_once(marker).unwrap().1,
        prs.split_once(marker).unwrap().1
    );
}

struct FixedClock;

impl WallClock for FixedClock {
    fn now_unix_ms(&self) -> u64 {
        NOW
    }
}

#[derive(Default)]
struct Scripted {
    calls: Mutex<Vec<CliCall>>,
    answer: Mutex<Option<CliAnswer>>,
    /// How long the next answer really takes.
    delay: Mutex<Duration>,
    /// Calls to the review source, and its answers. With none left it knows of no reviews.
    review_calls: Mutex<Vec<Value>>,
    reviews: Mutex<VecDeque<CliAnswer>>,
    /// The paths the list of files was asked for, and its answers. With none left it is refused.
    file_calls: Mutex<Vec<String>>,
    files: Mutex<VecDeque<CliAnswer>>,
}

/// The review source's answer about the pull request `url` names.
fn review_answer(url: &str, threads: Value, reviews: Value) -> CliAnswer {
    gh_json(
        REVIEW_SOURCE,
        &json!({"data": {"repository": {"pullRequest": {
            "url": url, "reviewThreads": threads, "reviews": reviews,
        }}}}),
    )
}

fn no_reviews(slots: &Value) -> CliAnswer {
    let word = |name: &str| slots[name].as_str().unwrap().split_once('=').unwrap().1;
    let url = format!(
        "https://github.com/{}/{}/pull/{}",
        word("owner"),
        word("name"),
        word("number")
    );
    let none = json!({"totalCount": 0, "nodes": []});
    review_answer(&url, none.clone(), none)
}

impl CliSources for Scripted {
    fn run(&self, call: CliCall) -> CliAnswer {
        if call.label == REVIEW_SOURCE {
            let slots: Value = serde_json::from_str(call.args.as_deref().unwrap()).unwrap();
            self.review_calls.lock().unwrap().push(slots.clone());
            let answer = self.reviews.lock().unwrap().pop_front();
            return answer.unwrap_or_else(|| no_reviews(&slots));
        }
        if call.label == FILES_SOURCE {
            let slots: Value = serde_json::from_str(call.args.as_deref().unwrap()).unwrap();
            let path = slots["path"].as_str().unwrap().to_owned();
            self.file_calls.lock().unwrap().push(path);
            let answer = self.files.lock().unwrap().pop_front();
            return answer.unwrap_or_else(CliAnswer::denied);
        }
        std::thread::sleep(std::mem::take(&mut *self.delay.lock().unwrap()));
        self.calls.lock().unwrap().push(call);
        self.answer
            .lock()
            .unwrap()
            .take()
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

#[derive(Debug)]
struct Executed {
    run: LoaderRun,
    report: RunReport,
    calls: Vec<(String, Option<Value>)>,
}

impl Executed {
    fn envelope(&self) -> Value {
        let LoaderOutput::Returned(text) = &self.run.output else {
            panic!("expected returned JSON, got {:?}", self.run.output);
        };
        serde_json::from_str(text).unwrap()
    }

    fn valid(&self) -> &ValidResult {
        match &self.report {
            RunReport::Valid(valid) => valid,
            RunReport::Failed(failure) => panic!("run failed: {failure:?}"),
        }
    }
}

/// The clock a loader reads with `Date.now()`. It stands still but for what is set here, so that
/// no test depends on how fast the machine is.
#[derive(Clone, Copy, Default)]
struct RunClock {
    /// How long each call of the panel's own source takes, in milliseconds.
    source: u64,
    /// The same for the review source.
    reviews: u64,
    /// How far every reading moves it.
    step: u64,
}

impl RunClock {
    /// `loader` with this clock in place of the real one.
    fn wind(self, loader: &str) -> String {
        const ENTRY: &str = "export default async function load(ctx) {";
        assert_eq!(loader.matches(ENTRY).count(), 1);
        let Self {
            source,
            reviews,
            step,
        } = self;
        loader.replacen(ENTRY, "async function load(ctx) {", 1)
            + &format!(
                r#"
let elapsed = 0;
class Date extends globalThis.Date {{
  static now() {{
    return elapsed += {step};
  }}
}}
export default (ctx) => load(Object.create(ctx, {{ cli: {{ value: {{
  async run(label, args) {{
    elapsed += label === "{REVIEW_SOURCE}" ? {reviews} : {source};
    return ctx.cli.run(label, args);
  }},
}} }} }}));
"#
            )
    }
}

struct Fixture {
    /// `None` leaves a loader the real clock.
    clock: Option<RunClock>,
    store: HostTrustSnapshot,
    kinds: KindIndex,
    sources: Arc<Scripted>,
    engine: QuickJsLoaderEngine,
}

impl Fixture {
    fn new() -> Self {
        let store = install(plugin_files());
        let sources = Arc::new(Scripted::default());
        let engine = QuickJsLoaderEngine::start_with_sources(
            // More than a real run gets, so that a slow machine can't end one early. The loaders'
            // own time limits are tested with `RunClock`.
            LoaderLimits {
                time_limit: Duration::from_secs(60),
                ..LoaderLimits::default()
            },
            Arc::new(FixedClock),
            sources.clone(),
        );
        Self {
            clock: Some(RunClock::default()),
            store,
            kinds: KindIndex::new(),
            sources,
            engine,
        }
    }

    /// What runs for `loader`: one that times itself gets this fixture's clock.
    fn source(&self, loader: &str) -> String {
        match self.clock {
            Some(clock) if loader.contains("Date.now()") => clock.wind(loader),
            _ => loader.to_owned(),
        }
    }

    fn resolve(&self, panel: &str) -> Result<(Resolved<'_>, PanelKinds), Problem> {
        let reference = PluginRef::parse(&format!("github@2/{panel}")).unwrap();
        let plugins = &self.store.plugins;
        let lock = LockInput::Missing;
        let resolved = resolve(&reference, SPACE, plugins, &lock).map_err(|problem| problem.1)?;
        let kinds = resolve_panel_kinds(&resolved, SPACE, plugins, &lock, &self.kinds)?;
        Ok((resolved, kinds))
    }

    /// The normal installed panel route. An input problem stops the run before engine dispatch.
    async fn run_resolved_panel(
        &self,
        panel: &str,
        params: Value,
        settings: Option<&str>,
        cursor: Option<&str>,
        answer: CliAnswer,
    ) -> Result<Executed, Problem> {
        let (resolved, kinds) = self.resolve(panel)?;
        let params = resolved_params(&resolved, params, settings)?.json;
        Ok(self
            .execute(&resolved, &kinds, params, cursor, None, answer)
            .await)
    }

    /// The same installed code and descriptor, without the normal parameter resolver.
    async fn run_raw_loader(
        &self,
        panel: &str,
        params: Value,
        cursor: Option<&str>,
        answer: CliAnswer,
    ) -> Executed {
        let (resolved, kinds) = self.resolve(panel).unwrap();
        self.execute(&resolved, &kinds, params.to_string(), cursor, None, answer)
            .await
    }

    async fn execute(
        &self,
        resolved: &Resolved<'_>,
        kinds: &PanelKinds,
        params: String,
        cursor: Option<&str>,
        selection: Option<SelectionContext>,
        answer: CliAnswer,
    ) -> Executed {
        let plugin = &resolved.plugin;
        let panel = resolved.panel_type;
        let kind = kinds.filled.as_deref();
        let descriptor = if let Some(kind) = kind {
            kind_descriptor(&plugin.manifest.name, kind)
        } else {
            RunDescriptor::Registry(
                panel_descriptor(&plugin.manifest.name, &resolved.panel_type_name, panel).unwrap(),
            )
        };
        let page = kind.and_then(|kind| kind.paging()).map(|_| PageContext {
            cursor: cursor.map(str::to_owned),
        });
        assert!(page.is_some() || cursor.is_none());
        *self.sources.answer.lock().unwrap() = Some(answer);
        let run = self
            .engine
            .run_in(
                SpaceId(SPACE.to_owned()),
                LoaderRequest {
                    checkout: None,
                    page,
                    source: self.source(&plugin.loaders[&panel.loader]),
                    params,
                    selection,
                    allowed_cli: Some(plugin.manifest.capabilities.clone()),
                    mcp_access: combined::ports::McpAccess::Denied,
                    events: LoaderEvents::default(),
                    stream_mode: combined::ports::StreamMode::Off,
                    time_limit_secs: combined::model::TIME_LIMIT_DEFAULT_SECS,
                    record_schema: kind.map(|kind| kind.record_schema()),
                },
            )
            .await
            .unwrap();
        let registry = RecordTypeRegistry::shipped().unwrap();
        let report = finish_scheduled_run(registry, &descriptor, kind, &run);
        let calls = std::mem::take(&mut *self.sources.calls.lock().unwrap())
            .into_iter()
            .map(|call| {
                let slots = call.args.map(|args| serde_json::from_str(&args).unwrap());
                (call.label, slots)
            })
            .collect();
        Executed { run, report, calls }
    }

    async fn first(&self, list: List, items: Value) -> Executed {
        self.run_resolved_panel(
            list.panel,
            json!({}),
            None,
            None,
            gh_json(list.label, &items),
        )
        .await
        .unwrap()
    }

    async fn detail(&self, selection: Option<SelectionContext>, answer: CliAnswer) -> Executed {
        let (resolved, kinds) = self.resolve(DETAIL_PANEL).unwrap();
        let settings = space_settings(json!({"github.repo": "acme/space-repo"}));
        let params = resolved_params(&resolved, json!({}), Some(&settings)).unwrap();
        assert_eq!(params.json, "{}");
        self.execute(&resolved, &kinds, params.json, None, selection, answer)
            .await
    }

    async fn selected_detail(&self, answer: CliAnswer) -> Executed {
        let result = self
            .detail(
                Some(selection(selected_issue(), Some("selected_issue"))),
                answer,
            )
            .await;
        assert_call(
            &result,
            DETAIL_SOURCE,
            Some(json!({"number":42, "repo":"github.com/other/widgets"})),
        );
        result
    }

    /// Get a dispatch seal from the real resolved fill. The list supplies the selection
    /// contract but does not need to run; restore supplies the selected Ref.
    fn pr_order(&self, space: &SpaceId, fill: PrFill) -> RunOrder {
        let (resolved, kinds) = self.resolve(fill.panel).unwrap();
        let settings = space_settings(json!({"github.repo": "acme/space-repo"}));
        let params = resolved_params(&resolved, json!({}), Some(&settings)).unwrap();
        let manifest = ExecutionManifest::from_resolution(&space.0, &resolved, &params, &kinds);
        let approval = creation_approval(
            &manifest,
            fill.panel,
            &resolved.plugin.hash,
            Origin::User,
            NOW,
            &TrustView {
                file: &self.store.file,
                overlay: &BTreeMap::new(),
            },
        )
        .unwrap();
        let mut trust = self.store.clone();
        trust.file = Arc::new(trust.file.with_approval(approval));

        let now = Millis(0);
        let mut scheduler =
            Scheduler::new_selection_aware(SchedulerSettings::production(), Default::default());
        let mut panels = PanelStore::new(Default::default());
        let mut selections = SelectionStore::new().unwrap();
        let mut bus = EventBus::new(HostId("github-test".into()), Default::default());
        let mut ids = TestIds(0);
        let connection = ConnectionId(1);
        let names = [PRS.panel, fill.panel];
        scheduler.trust_changed(trust, now, NOW);
        scheduler.add_space(space);
        scheduler.connect_selection(connection);
        panels.start(now);
        panels.add_space(space, now);
        panels.apply_listing(
            space,
            Ok(Some(DirListing {
                entries: names
                    .iter()
                    .map(|&name| ListedEntry {
                        name: name.into(),
                        kind: EntryKind::Directory,
                    })
                    .collect(),
                truncated: false,
            })),
            now,
        );
        for name in names {
            let text = json!({"version": 1, "plugin": format!("github@2/{name}")}).to_string();
            panels.apply_read(
                &PanelFolder::Workspace {
                    space: space.clone(),
                    panel: name.into(),
                },
                PANEL_FILE,
                PanelRead::Found {
                    hash: ContentHash(Sha256::digest(text.as_bytes()).into()),
                    bytes: text.into_bytes(),
                },
                now,
                &mut ids,
            );
        }
        scheduler.set_panels(space, panels.plugin_panels(space), now, NOW);
        for file in [SpaceFile::Settings, SpaceFile::Lock] {
            scheduler.apply_space_file(space, file, Ok(None), now, NOW);
        }
        let mut turn = selections
            .scheduling_turn(space, &panels, &mut scheduler)
            .unwrap();
        assert!(turn
            .apply(
                connection,
                "selected_pr",
                SelectionOperation::Restore(
                    NonNullSelectionValue::from_json(pr_ref("acme/space-repo")).unwrap(),
                )
            )
            .is_some());
        let batch = turn.seal();
        scheduler
            .apply_selection_turn(
                batch,
                now,
                Scheduler::publication_context(&mut bus, NOW, &mut || Some(1)),
            )
            .unwrap();
        scheduler
            .drain_effects()
            .into_iter()
            .find_map(|effect| match effect {
                SchedulerEffect::Run(order) if order.panel == fill.panel => Some(order),
                _ => None,
            })
            .expect("dispatch the approved PR fill after restore")
    }

    async fn scheduled_pr(
        &self,
        order: &RunOrder,
        selection: Option<SelectionContext>,
        cursor: Option<&str>,
        answer: Option<CliAnswer>,
    ) -> (Executed, Option<LoaderViewVerdict>) {
        let registry = RecordTypeRegistry::shipped().unwrap();
        let kind = order.kind.as_deref().unwrap();
        let validation = order.s2.validation.clone();
        let (view, key) =
            LoaderView::new(kind.view().unwrap().to_string().into(), NOW, move |run| {
                match validation.prepare(registry, run) {
                    ScheduledPreparation::Refused(_) => LoaderPreflight::Refused,
                    ScheduledPreparation::Admitted(prepared) => match prepared.shape() {
                        ResultShape::BareArray => LoaderPreflight::BareArray,
                        ResultShape::EnvelopeRecords => LoaderPreflight::EnvelopeRecords,
                    },
                }
            });
        let mut page = order.page.clone();
        if let Some(cursor) = cursor {
            page.as_mut().unwrap().cursor = Some(cursor.into());
        }
        *self.sources.answer.lock().unwrap() = answer;
        let (run, outcome) = self
            .engine
            .run_scheduled(
                order.space.clone(),
                ScheduledLoaderRequest {
                    loader: LoaderRequest {
                        checkout: None,
                        source: self.source(&order.loader),
                        params: order.params.clone(),
                        page,
                        selection,
                        allowed_cli: Some(order.allowed_cli.clone()),
                        mcp_access: order.mcp_access.clone(),
                        events: LoaderEvents::default(),
                        stream_mode: combined::ports::StreamMode::Off,
                        time_limit_secs: combined::model::TIME_LIMIT_DEFAULT_SECS,
                        record_schema: order.record_schema(),
                    },
                    view: Some(view),
                    emission: None,
                },
                RunFence::new(),
            )
            .await
            .unwrap()
            .into_parts();
        let verdict = match outcome {
            ScheduledViewOutcome::Checked(receipt) => Some(receipt.verdict_for(&key).unwrap()),
            ScheduledViewOutcome::Unchecked => None,
            other => panic!("scheduled View did not complete: {other:?}"),
        };
        let report = finish_scheduled_run(registry, &order.descriptor, Some(kind), &run);
        let calls = std::mem::take(&mut *self.sources.calls.lock().unwrap())
            .into_iter()
            .map(|call| {
                (
                    call.label,
                    call.args.map(|args| serde_json::from_str(&args).unwrap()),
                )
            })
            .collect();
        (Executed { run, report, calls }, verdict)
    }
}

struct TestIds(u64);

impl IdSource for TestIds {
    fn take_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

fn pr_ref(scope: &str) -> Value {
    json!({"backend": "github", "site": "github.com", "scope": scope, "id": "42"})
}

fn pr_selection(value: Value, last: Option<&str>) -> SelectionContext {
    SelectionContext {
        state: BTreeMap::from([("selected_pr".into(), value)]),
        last: last.map(str::to_owned),
    }
}

fn pr_export(scope: &str) -> Value {
    let mut data = pull(42);
    data["url"] = json!(format!("https://GitHub.com/{scope}/pull/42"));
    data["additions"] = json!(81);
    data["deletions"] = json!(4);
    data["body"] = json!("This is the PR body.");
    data["comments"] = json!([]);
    data
}

fn check_export(state: &str, bucket: &str) -> Value {
    json!({"name":"build", "state":state, "bucket":bucket, "link":"",
        "startedAt":"0001-01-01T00:00:00Z", "completedAt":"0001-01-01T00:00:00Z"})
}

fn diff_answer(text: &str) -> CliAnswer {
    CliAnswer::value(
        DIFF.source,
        CliValue::Text(text.into()),
        NOW - 1000,
        TraceOutcome::Ok,
    )
}

fn added_diff(path: &str, line: &str) -> String {
    format!("diff --git a/{path} b/{path}\nnew file mode 100644\nindex 0000000..abcd123\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+{line}\n")
}

const TERMINAL_PAGE: &str = r#"{"next_cursor":null,"truncated":false}"#;

fn assert_pr_page(fill: PrFill, result: &Executed) {
    let envelope = result.envelope();
    if fill.panel == DIFF.panel {
        assert_eq!(
            envelope["page"],
            serde_json::from_str::<Value>(TERMINAL_PAGE).unwrap()
        );
    } else {
        assert!(envelope.get("page").is_none());
    }
}

#[tokio::test]
async fn github_g3_selected_pr_routes_all_fills() {
    let fixture = Fixture::new();
    for fill in PR_FILLS {
        let order = fixture.pr_order(&SpaceId(SPACE.into()), fill);
        assert_eq!(
            order.s2.selection.as_deref(),
            Some(&pr_selection(pr_ref("acme/space-repo"), None))
        );
        for (scope, last) in [
            ("acme/space-repo", Some("selected_pr")),
            ("Other/Widgets", None),
        ] {
            let mut selected = pr_ref(scope);
            selected["backend"] = json!("GitHub");
            selected["site"] = json!("GitHub.COM");
            let answer = match fill.panel {
                "pr-detail" => gh_json(fill.source, &pr_export(scope)),
                "checks" => gh_json(fill.source, &json!([check_export("SUCCESS", "pass")])),
                "diff" => diff_answer(&added_diff("file", "new")),
                _ => unreachable!(),
            };
            let (result, verdict) = fixture
                .scheduled_pr(
                    &order,
                    Some(pr_selection(selected, last)),
                    None,
                    Some(answer),
                )
                .await;
            assert_call(
                &result,
                fill.source,
                Some(json!({
                    "number":42, "repo": format!("github.com/{}", scope.to_ascii_lowercase()),
                })),
            );
            assert_eq!(result.valid().records.len(), 1);
            assert_eq!(verdict, Some(LoaderViewVerdict::Passed), "{}", fill.panel);
        }
        let mut foreign_backend = pr_ref("other/widgets");
        foreign_backend["backend"] = json!("jira");
        let mut foreign_site = pr_ref("other/widgets");
        foreign_site["site"] = json!("github.example");
        let mut bad_id = pr_ref("other/widgets");
        bad_id["id"] = json!("042");
        let bad_scope = pr_ref("github.com/other/widgets");
        for input in [
            Some(foreign_backend),
            Some(foreign_site),
            Some(bad_id),
            Some(bad_scope),
            None,
        ] {
            let (result, verdict) = fixture
                .scheduled_pr(
                    &order,
                    input.map(|value| pr_selection(value, None)),
                    None,
                    None,
                )
                .await;
            assert!(result.calls.is_empty() && result.run.trace.entries().is_empty());
            assert_eq!(result.envelope()["type"], fill.record);
            assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
            assert!(result.valid().records.is_empty() && result.valid().errors.is_empty());
            assert_pr_page(fill, &result);
            assert_eq!(verdict, Some(LoaderViewVerdict::Passed), "{}", fill.panel);
        }
    }
}

impl Fixture {
    async fn pr_reply(
        &self,
        order: &RunOrder,
        cursor: Option<&str>,
        answer: Option<CliAnswer>,
    ) -> (Executed, Option<LoaderViewVerdict>) {
        self.scheduled_pr(
            order,
            order.s2.selection.as_deref().cloned(),
            cursor,
            answer,
        )
        .await
    }

    async fn pr_process(
        &mut self,
        fill: PrFill,
        stdout: &str,
        status: i32,
    ) -> (Executed, Option<LoaderViewVerdict>) {
        self.pr_processes(fill, (stdout, status), ("", 1)).await
    }

    /// Runs the approved commands for real: `gh` is a script that prints `own`, or `files` when it
    /// is asked for the list of files, and exits with their status.
    async fn pr_processes(
        &mut self,
        fill: PrFill,
        (stdout, status): (&str, i32),
        (files, files_status): (&str, i32),
    ) -> (Executed, Option<LoaderViewVerdict>) {
        let scratch = ShortTempDir::new();
        let cwd = scratch.path().join("space");
        fs::create_dir(&cwd).unwrap();
        fs::write(cwd.join("response"), stdout).unwrap();
        fs::write(cwd.join("files"), files).unwrap();
        let CliAnswer {
            result: Ok(CliValue::Json(none)),
            ..
        } = no_reviews(&json!({
            "owner": "owner=acme", "name": "name=space-repo", "number": "number=42"
        }))
        else {
            unreachable!()
        };
        fs::write(cwd.join("reviews"), none.to_string()).unwrap();
        let program = scratch.path().join("fixture-gh");
        let stderr = if status == 0 {
            ""
        } else {
            "echo g3-private-stderr >&2\n"
        };
        write_executable(
            &program,
            &format!("#!/bin/sh\n[ \"$2\" = graphql ] && exec /bin/cat ./reviews\n[ \"$1\" = api ] && {{ /bin/cat ./files; exit {files_status}; }}\n/bin/cat ./response || exit 93\n{stderr}exit {status}\n"),
        );

        let readme: Value = serde_json::from_str(&readme_settings()).unwrap();
        let entry = |label: &str| {
            let entries = readme["cli"].as_array().unwrap();
            let mut entry = entries
                .iter()
                .find(|entry| entry["label"] == label)
                .unwrap()
                .clone();
            entry["program"] = json!(program);
            entry
        };
        let mut settings = json!({
            "version": 1, "cli": [entry(fill.source), entry(REVIEW_SOURCE), entry(FILES_SOURCE)],
        });
        let pending = parse_host_settings(&settings.to_string()).unwrap();
        let definition = pending.entry(fill.source).unwrap();
        assert_eq!(pending.state(definition), EntryState::Pending);
        let review = pending.entry(REVIEW_SOURCE).unwrap();
        let files = pending.entry(FILES_SOURCE).unwrap();
        settings["approvals"] = json!({
            fill.source: definition.definition_hash, REVIEW_SOURCE: review.definition_hash,
            FILES_SOURCE: files.definition_hash,
        });
        let approved = parse_host_settings(&settings.to_string()).unwrap();
        assert_eq!(
            approved.state(approved.entry(fill.source).unwrap()),
            EntryState::Approved
        );
        let broker = SourceBroker::new(SourceParts {
            settings: Arc::new(FixedSettings::loaded(&settings.to_string())),
            runner: Arc::new(CliRunner::new(Some(scratch.path().to_owned()))),
            mcp_runner: Arc::new(NoMcpRunner),
            dirs: Arc::new(FsProjectDirs),
            clock: Arc::new(MonotonicClock::new()),
            wall: Arc::new(FixedClock),
        });
        self.engine = QuickJsLoaderEngine::start_with_sources(
            LoaderLimits::default(),
            Arc::new(FixedClock),
            Arc::new(broker),
        );
        let order = self.pr_order(&SpaceId(cwd.to_str().unwrap().into()), fill);
        self.pr_reply(&order, None, None).await
    }
}

fn passed(observation: &(Executed, Option<LoaderViewVerdict>)) -> &ValidResult {
    let valid = observation.0.valid();
    assert_eq!(observation.1, Some(LoaderViewVerdict::Passed));
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    assert!(valid.errors.is_empty());
    valid
}

fn assert_pr_error(
    observation: &(Executed, Option<LoaderViewVerdict>),
    fill: PrFill,
    code: &str,
    message: &str,
) {
    let (result, verdict) = observation;
    let valid = result.valid();
    assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors);
    assert_eq!(*verdict, Some(LoaderViewVerdict::PreflightRefused));
    let envelope = result.envelope();
    assert_eq!(envelope["type"], fill.record);
    assert_eq!(envelope["records"], json!([]));
    assert_eq!(
        envelope["errors"],
        json!([{"source":fill.source, "code":code, "message":message}])
    );
    assert!(envelope.get("as_of").is_none());
    assert_pr_page(fill, result);
}

const BAD_PR: &str = "gh pr view returned unusable data.";
const BAD_CHECKS: &str = "gh pr checks returned unusable data.";
const BAD_DIFF: &str = "gh pr diff returned an unsupported or malformed diff.";

#[tokio::test]
async fn github_g3_source_errors_are_not_empty_draws() {
    let fixture = Fixture::new();
    for fill in PR_FILLS {
        let order = fixture.pr_order(&SpaceId(SPACE.into()), fill);
        let observation = fixture
            .pr_reply(&order, None, Some(CliAnswer::denied()))
            .await;
        assert_failure(&observation.0, RunErrorCode::NotApproved);
        assert_eq!(observation.1, None);

        let status = format!("{}: the command exited with status 4", fill.source);
        let overflow = format!(
            "{}: the command wrote more than 2000000 bytes; its output was refused",
            fill.source
        );
        let generic = match fill.panel {
            "pr-detail" => "gh couldn't fetch pull request detail",
            "checks" => "gh couldn't fetch pull request checks",
            "diff" => "gh couldn't fetch pull request diff",
            _ => unreachable!(),
        };
        for (source_code, broker_message, code, message) in [
            (
                CliErrorCode::SourceTimeout,
                "a timeout",
                "source_timeout",
                "gh didn't answer in time",
            ),
            (
                CliErrorCode::RateLimited,
                "a backoff",
                "rate_limited",
                "gh is waiting out its backoff",
            ),
            (CliErrorCode::BadArgs, &status, "source_failed", generic),
            (
                CliErrorCode::SourceFailed,
                &status,
                "auth_required",
                "gh isn't signed in to GitHub on this host: run gh auth login",
            ),
            (
                CliErrorCode::SourceFailed,
                &overflow,
                "source_failed",
                &overflow,
            ),
            (
                CliErrorCode::SourceFailed,
                "the command couldn't be started",
                "source_failed",
                "the command couldn't be started",
            ),
        ] {
            // The diff goes on to the list of files instead: see the large pull requests' tests.
            if fill.panel == DIFF.panel
                && (source_code == CliErrorCode::RateLimited || broker_message == overflow)
            {
                continue;
            }
            let answer = CliAnswer::refused(fill.source, source_code, broker_message.to_owned());
            let observation = fixture.pr_reply(&order, None, Some(answer)).await;
            assert_pr_error(&observation, fill, code, message);
            assert_call(
                &observation.0,
                fill.source,
                Some(json!({"number":42, "repo":"github.com/acme/space-repo"})),
            );
        }
    }
}

fn charged_bytes(value: &str) -> usize {
    value
        .chars()
        .map(|c| match c {
            '\0'..='\u{1f}' => 6,
            '"' | '\\' => 2,
            _ => c.len_utf8(),
        })
        .sum()
}

fn assert_clipped_prefix(input: &str, output: &Value, limit: usize) {
    let output = output.as_str().unwrap();
    let tail = input.strip_prefix(output).expect("a scalar-aligned prefix");
    let next = tail.chars().next().expect("omitted at least one scalar");
    let bytes = charged_bytes(output);
    assert!(bytes <= limit && bytes + charged_bytes(next.encode_utf8(&mut [0; 4])) > limit);
}

#[tokio::test]
async fn github_g3_pr_detail_maps_and_bounds_export() {
    let fixture = Fixture::new();
    let order = fixture.pr_order(&SpaceId(SPACE.into()), PR_DETAIL);
    let run = |data: &Value| fixture.pr_reply(&order, None, Some(gh_json(PR_DETAIL.source, data)));
    let base = pr_export("Acme/Space-Repo");
    let mut data = base.clone();
    data["statusCheckRollup"] = json!([
        {"status":"COMPLETED", "conclusion":"NeUtRaL"},
        {"state":"ERROR"},
        {"status":"IN_PROGRESS"}
    ]);
    data["reviewDecision"] = json!("changes_requested");
    data["comments"] = json!([
        gh_comment("octocat", DETAIL_UPDATED, "first"),
        {"author":null, "createdAt":DETAIL_UPDATED, "body":"second"},
        gh_comment("", DETAIL_UPDATED, "third"),
        gh_comment("app/", DETAIL_UPDATED, "fourth")
    ]);
    for (native, draft, mapped, actor, author) in [
        ("oPeN", true, "Draft", json!({"login":"octocat"}), "octocat"),
        ("ClOsEd", true, "Closed", Value::Null, "ghost"),
        ("MERGED", false, "Merged", json!({"login":""}), "ghost"),
        (
            "OPEN",
            false,
            "Open",
            json!({"is_bot":true, "login":"app/"}),
            "ghost",
        ),
        (
            "OPEN",
            false,
            "Open",
            json!({"is_bot":true, "login":"app/dependabot"}),
            "app/dependabot",
        ),
        (
            "OPEN",
            false,
            "Open",
            json!({"is_bot":false, "login":"app/"}),
            "app/",
        ),
    ] {
        data["state"] = json!(native);
        data["isDraft"] = json!(draft);
        data["author"] = actor;
        let observation = run(&data).await;
        let detail = &passed(&observation).records[0];
        assert_eq!(
            detail["pull_request"],
            json!({
                "ref":pr_ref("acme/space-repo"), "title":"Pull 42", "url":base["url"],
                "state":mapped, "author":author, "head":"feature/topic", "base":"main",
                "updated_at":base["updatedAt"], "assignees":["hubot","octocat"],
                "review":{"state":"ChangesRequested"},
                "checks":{"state":"Failing","total":3,"failed":1},
                "additions":81, "deletions":4
            })
        );
        assert_eq!(detail["body_markdown"], base["body"]);
        assert_eq!(
            detail["comments"],
            json!([
                detail_comment("octocat", DETAIL_UPDATED, "first"),
                detail_comment("ghost", DETAIL_UPDATED, "second"),
                detail_comment("ghost", DETAIL_UPDATED, "third"),
                detail_comment("app/", DETAIL_UPDATED, "fourth")
            ])
        );
        assert!(detail.get("comments_total").is_none());
    }
    for (assignees, comments) in [(Value::Null, json!([])), (json!([]), Value::Null)] {
        data = base.clone();
        data["assignees"] = assignees;
        data["comments"] = comments;
        data["statusCheckRollup"] = Value::Null;
        let observation = run(&data).await;
        let detail = &passed(&observation).records[0];
        assert_eq!(detail["pull_request"]["assignees"], json!([]));
        assert_eq!(
            detail["pull_request"]["checks"],
            json!({"state":"None","total":0,"failed":0})
        );
        assert_eq!(detail["comments"], json!([]));
        assert!(detail.get("comments_total").is_none());
    }
    for (field, bad) in [
        ("number", json!(41)),
        ("number", json!("42")),
        ("url", json!("https://github.com/acme/space-repo/pull/41")),
        ("url", json!("https://github.com/other/space-repo/pull/42")),
        ("url", json!("https://github.com/acme/space-repo/pull/42?x")),
        (
            "url",
            json!("https://github.com:443/acme/space-repo/pull/42"),
        ),
        (
            "url",
            json!("https://user@github.com/acme/space-repo/pull/42"),
        ),
        ("state", json!("DRAFT")),
        ("title", json!("")),
        ("headRefName", Value::Null),
        ("isDraft", json!(1)),
        ("reviewDecision", Value::Null),
        ("additions", json!(-1)),
        ("deletions", json!(1.2)),
        ("author", json!({})),
        ("author", json!({"login":null})),
        ("assignees", json!({"nodes":[]})),
        ("assignees", json!([{"login":""}])),
        ("comments", json!({"nodes":[]})),
        (
            "comments",
            json!([{"body":"missing author", "createdAt":DETAIL_UPDATED}]),
        ),
        (
            "comments",
            json!([{"author":{}, "body":"missing login", "createdAt":DETAIL_UPDATED}]),
        ),
        ("statusCheckRollup", json!([{"state":null}])),
    ] {
        let mut malformed = base.clone();
        malformed[field] = bad;
        assert_pr_error(&run(&malformed).await, PR_DETAIL, "source_failed", BAD_PR);
    }
    for field in PR_DETAIL_FIELDS.split(',') {
        let mut malformed = base.clone();
        assert!(malformed.as_object_mut().unwrap().remove(field).is_some());
        assert_pr_error(&run(&malformed).await, PR_DETAIL, "source_failed", BAD_PR);
    }

    let mut large = base.clone();
    let display = "🔔é\\\"\t".repeat(1000);
    large["title"] = json!(&display);
    large["author"]["login"] = json!(&display);
    large["headRefName"] = json!(format!("h{display}"));
    large["baseRefName"] = json!(format!("b{display}"));
    let body = "👋é\\\"\t".repeat(5000);
    large["body"] = json!(&body);
    let comments: Vec<_> = (0..20)
        .map(|index| {
            gh_comment(
                "octocat",
                DETAIL_UPDATED,
                &format!("{index} {}", "é".repeat(8000)),
            )
        })
        .collect();
    large["comments"] = json!(comments);
    large["comments"]
        .as_array_mut()
        .unwrap()
        .insert(1, gh_comment("big", DETAIL_UPDATED, &"🔔".repeat(4100)));
    let observation = run(&large).await;
    let detail = &passed(&observation).records[0];
    let embedded = &detail["pull_request"];
    assert!(embedded.to_string().len() <= RECORD_MAX_BYTES);
    assert_eq!(embedded["ref"], pr_ref("acme/space-repo"));
    assert_eq!(embedded["url"], base["url"]);
    assert_eq!(embedded["updated_at"], base["updatedAt"]);
    assert_clipped_prefix(&display, &embedded["title"], 512);
    assert_clipped_prefix(&display, &embedded["author"], 4096);
    assert!(large["headRefName"]
        .as_str()
        .unwrap()
        .starts_with(embedded["head"].as_str().unwrap()));
    assert!(embedded["head"].as_str().unwrap().starts_with('h'));
    assert!(embedded["base"].as_str().unwrap().starts_with('b'));
    assert_clipped_prefix(&body, &detail["body_markdown"], 65536);
    assert!(detail.to_string().len() <= 262144);
    assert_eq!(detail["comments_total"], 21);
    let retained = detail["comments"].as_array().unwrap();
    assert!(!retained.is_empty() && retained.len() < 20);
    for (record, original) in retained.iter().zip(&comments) {
        assert_eq!(
            *record,
            detail_comment(
                "octocat",
                DETAIL_UPDATED,
                original["body"].as_str().unwrap()
            )
        );
    }
    large["comments"]
        .as_array_mut()
        .unwrap()
        .push(json!({"author":null, "createdAt":false, "body":"too late"}));
    assert_pr_error(&run(&large).await, PR_DETAIL, "source_failed", BAD_PR);

    let mut many = base.clone();
    let logins: Vec<_> = (0..65).map(|index| format!("user-{index}")).collect();
    many["assignees"] = json!(logins
        .iter()
        .map(|login| json!({"login":login}))
        .collect::<Vec<_>>());
    many["comments"] = json!(vec![gh_comment("", DETAIL_UPDATED, "comment"); 101]);
    let observation = run(&many).await;
    let detail = &passed(&observation).records[0];
    assert_eq!(detail["pull_request"]["assignees"], json!(logins[..64]));
    assert_eq!(detail["comments"].as_array().unwrap().len(), 100);
    assert_eq!(detail["comments_total"], 101);
    many["assignees"][64] = json!({"login":17});
    assert_pr_error(&run(&many).await, PR_DETAIL, "source_failed", BAD_PR);
    let mut invalid_date = base;
    invalid_date["comments"] = json!([gh_comment("octocat", "not a date", "body")]);
    assert_failure(&run(&invalid_date).await.0, RunErrorCode::InvalidOutput);
}

#[tokio::test]
async fn github_g3_checks_map_export_and_refuse_bad_results() {
    let fixture = Fixture::new();
    let order = fixture.pr_order(&SpaceId(SPACE.into()), CHECKS);
    let run = |data: &Value| fixture.pr_reply(&order, None, Some(gh_json(CHECKS.source, data)));
    let cases = [
        ("SUCCESS", "pass", "Passed"),
        ("FAILURE", "fail", "Failed"),
        ("CANCELLED", "cancel", "Cancelled"),
        ("SKIPPED", "skipping", "Skipped"),
        ("IN_PROGRESS", "pending", "Running"),
        ("PENDING", "pending", "Queued"),
    ];
    let mut exports: Vec<_> = cases
        .iter()
        .map(|(state, bucket, _)| check_export(state, bucket))
        .collect();
    for export in &mut exports[..3] {
        export["link"] = json!("https://ci.example/build");
        export["startedAt"] = json!(DETAIL_UPDATED);
        export["completedAt"] = json!("2024-02-29T10:40:00Z");
    }
    let observation = run(&json!(exports)).await;
    let checks = &passed(&observation).records;
    assert_eq!(checks.len(), cases.len());
    for (index, (record, (native, _, state))) in checks.iter().zip(cases).enumerate() {
        assert_eq!(record["state"], state);
        assert_eq!(record["native_state"], native);
        assert_eq!(record["name"], "build");
        assert_eq!(
            record["subject"],
            json!({"type":"pull_request", "ref":pr_ref("acme/space-repo")})
        );
        let mut check_ref = pr_ref("acme/space-repo");
        check_ref["id"] = json!(format!("pr-42-check-{}", index + 1));
        assert_eq!(record["ref"], check_ref);
        if index < 3 {
            assert_eq!(record["url"], "https://ci.example/build");
            assert_eq!(record["started_at"], DETAIL_UPDATED);
            assert_eq!(record["finished_at"], "2024-02-29T10:40:00Z");
        } else {
            assert_eq!(record["url"], "https://github.com/acme/space-repo/pull/42");
            assert!(record.get("started_at").is_none() && record.get("finished_at").is_none());
        }
    }
    assert!(passed(&run(&json!([])).await).records.is_empty());
    let base = check_export("SUCCESS", "pass");
    for data in [json!({}), json!([null]), json!([{"name":"build"}])] {
        assert_pr_error(&run(&data).await, CHECKS, "source_failed", BAD_CHECKS);
    }
    for (field, bad) in [
        ("name", json!("")),
        ("state", json!("")),
        ("bucket", json!("unknown")),
        ("link", Value::Null),
        ("startedAt", json!(0)),
        ("completedAt", Value::Null),
    ] {
        let mut malformed = base.clone();
        malformed[field] = bad;
        assert_pr_error(
            &run(&json!([malformed])).await,
            CHECKS,
            "source_failed",
            BAD_CHECKS,
        );
    }
    assert_eq!(
        passed(&run(&json!(vec![base.clone(); 1000])).await)
            .records
            .len(),
        1000
    );
    assert_pr_error(
        &run(&json!(vec![base.clone(); 1001])).await,
        CHECKS,
        "source_failed",
        "gh pr checks returned more than 1000 checks.",
    );
    for (field, value) in [("link", "not a URI"), ("startedAt", "not RFC 3339")] {
        let mut invalid = base.clone();
        invalid[field] = json!(value);
        assert_failure(&run(&json!([invalid])).await.0, RunErrorCode::InvalidOutput);
    }
    let mut large = base;
    large["name"] = json!("x".repeat(4096));
    large["state"] = json!("y".repeat(4096));
    let observation = run(&json!([large])).await;
    assert!(assert_failure(&observation.0, RunErrorCode::InvalidOutput)
        .summary
        .contains("8192"));
    large["state"] = json!("SUCCESS");
    let observation = run(&json!(vec![large; 250])).await;
    assert!(assert_failure(&observation.0, RunErrorCode::InvalidOutput)
        .summary
        .contains("983040"));
}

#[tokio::test]
async fn github_g3_checks_nonzero_is_source_failed() {
    let mut fixture = Fixture::new();
    let mut failure = check_export("FAILURE", "fail");
    failure["name"] = json!("g3-private-check-output");
    let data = json!([failure, check_export("IN_PROGRESS", "pending")]).to_string();
    let good = fixture.pr_process(CHECKS, &data, 0).await;
    let rows = &passed(&good).records;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["state"], "Failed");
    assert_eq!(rows[1]["state"], "Running");
    let failed = fixture.pr_process(CHECKS, &data, 1).await;
    assert_pr_error(
        &failed,
        CHECKS,
        "source_failed",
        "github-pr-checks: the command exited with status 1",
    );
    let envelope = failed.0.envelope().to_string();
    assert!(!envelope.contains("g3-private") && !envelope.contains("valid JSON"));
}

fn deleted_diff(path: &str, line: &str) -> String {
    format!("diff --git a/{path} b/{path}\ndeleted file mode 100644\nindex abcd123..0000000\n--- a/{path}\t\n+++ /dev/null\n@@ -1 +0,0 @@\n-{line}\n")
}

fn symlink_diff(path: &str, target: &str) -> String {
    added_diff(path, target)
        .replacen("new file mode 100644", "new file mode 120000", 1)
        .replacen(&format!("+++ b/{path}\n"), &format!("+++ b/{path}\t\n"), 1)
        + "\\ No newline at end of file\n"
}

fn diff_record(path: &str, status: &str, patch: &str, binary: bool, counts: [u64; 2]) -> Value {
    let [additions, deletions] = counts;
    json!({"path":path, "status":status, "binary":binary, "additions":additions,
        "deletions":deletions, "patch":patch, "truncated":false})
}

#[tokio::test]
async fn github_g3_diff_parses_git_sections() {
    let fixture = Fixture::new();
    let order = fixture.pr_order(&SpaceId(SPACE.into()), DIFF);
    let run = |text: &str| fixture.pr_reply(&order, None, Some(diff_answer(text)));
    let mode =
        "diff --git a/file with b/side b/file with b/side\nold mode 100644\nnew mode 100755\n";
    let empty_add = "diff --git a/empty b/empty\nnew file mode 100644\nindex 0000000..e69de29\n";
    let empty_delete =
        "diff --git a/gone b/gone\ndeleted file mode 100644\nindex e69de29..0000000\n";
    let rename = "diff --git a/old b/side b/new and space\nsimilarity index 100%\nrename from old b/side\nrename to new and space\n";
    let copy = concat!(
        "diff --git \"a/caf\\303\\251\\\\tab\\t\\\"\" \"b/caf\\303\\251-copy\"\n",
        "similarity index 100%\ncopy from \"caf\\303\\251\\\\tab\\t\\\"\"\ncopy to \"caf\\303\\251-copy\"\n",
    );
    let binary = "diff --git a/bin b/bin\nindex 9c7a64d..15b41e9 100644\nBinary files a/bin and b/bin differ\n";
    let binary_space = concat!(
        "diff --git a/bin and /dev/null b/bin and /dev/null\n",
        "Binary files a/bin and /dev/null and b/bin and /dev/null differ\n",
    );
    let binary_blocks = concat!(
        "diff --git a/data b/data\nindex 9c7a64d..15b41e9 100644\nGIT binary patch\n",
        "literal 3\nKcmZQz0000200961\n\ndelta 3\nKcmZQz0000200961\n\n",
    );
    let edited = concat!(
        "diff --git a/é with space b/é with space\r\nindex 1111111..2222222 100644\r\n",
        "--- a/é with space\t\r\n+++ b/é with space\t\r\n@@ -1,3 +1,3 @@ a heading\r\n",
        " keep\r\n---data\r\n+++data\r\n keep too\r\n@@ -7 +7 @@\r\n-old\r\n",
        "\\ No newline at end of file\r\n+new\r\n\\ No newline at end of file",
    );
    let adjacent = concat!(
        "diff --git a/adjacent b/adjacent\n--- a/adjacent\n+++ b/adjacent\n",
        "@@ -1 +1 @@\n-old\n+new\n@@ -2 +2 @@\n-before\n+after\n",
    );
    let anchored = concat!(
        "diff --git a/anchored b/anchored\n--- a/anchored\n+++ b/anchored\n",
        "@@ -0,0 +1 @@\n+intro\n@@ -1 +2 @@\n-old\n+new\n",
        "@@ -2 +2,0 @@\n-removed\n@@ -2,0 +3 @@\n+tail\n",
    );
    let mut renamed = diff_record("new and space", "Renamed", rename, false, [0, 0]);
    renamed["old_path"] = json!("old b/side");
    let mut copied = diff_record("café-copy", "Copied", copy, false, [0, 0]);
    copied["old_path"] = json!("café\\tab\t\"");
    let observation = run(&[
        mode,
        empty_add,
        empty_delete,
        rename,
        copy,
        binary,
        binary_space,
        binary_blocks,
        adjacent,
        anchored,
        edited,
    ]
    .concat())
    .await;
    assert_eq!(
        passed(&observation).records,
        [
            diff_record("file with b/side", "Modified", mode, false, [0, 0]),
            diff_record("empty", "Added", empty_add, false, [0, 0]),
            diff_record("gone", "Deleted", empty_delete, false, [0, 0]),
            renamed,
            copied,
            diff_record("bin", "Modified", binary, true, [0, 0]),
            diff_record("bin and /dev/null", "Modified", binary_space, true, [0, 0]),
            diff_record("data", "Modified", binary_blocks, true, [0, 0]),
            diff_record("adjacent", "Modified", adjacent, false, [2, 2]),
            diff_record("anchored", "Modified", anchored, false, [3, 2]),
            diff_record("é with space", "Modified", edited, false, [2, 2]),
        ]
    );
    assert_pr_page(DIFF, &observation.0);
    let observation = run("").await;
    assert!(passed(&observation).records.is_empty());
    assert_pr_page(DIFF, &observation.0);

    let sha256 = "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813";
    let sha256_add = empty_add.replace("e69de29", &sha256[..7]);
    let sha256_delete = empty_delete
        .replace("0000000", &"0".repeat(64))
        .replace("e69de29", sha256);
    let observation = run(&[sha256_add.as_str(), &sha256_delete].concat()).await;
    assert_eq!(
        passed(&observation).records,
        [
            diff_record("empty", "Added", &sha256_add, false, [0, 0]),
            diff_record("gone", "Deleted", &sha256_delete, false, [0, 0]),
        ]
    );
    let same_index = "index abcd123..abcd123\n";
    let same_mode = [mode, same_index].concat();
    let same_rename = [rename, same_index].concat();
    let same_copy = [copy, same_index].concat();
    let observation = run(&[same_mode.as_str(), &same_rename, &same_copy].concat()).await;
    let records = &passed(&observation).records;
    assert_eq!(records.len(), 3);
    for (record, (status, patch)) in records.iter().zip([
        ("Modified", &same_mode),
        ("Renamed", &same_rename),
        ("Copied", &same_copy),
    ]) {
        assert_eq!(record["status"], status);
        assert_eq!(record["patch"], patch.as_str());
        assert_eq!(record["additions"], 0);
        assert_eq!(record["deletions"], 0);
    }

    // Absent an index, the change score alone still requires a body.
    for (header, markers, status, old_path, path) in [
        (
            rename.replace("100%", "90%"),
            "--- a/old b/side\t\n+++ b/new and space\t\n",
            "Renamed",
            Some("old b/side"),
            "new and space",
        ),
        (
            copy.replace("100%", "90%"),
            "--- \"a/caf\\303\\251\\\\tab\\t\\\"\"\n+++ \"b/caf\\303\\251-copy\"\n",
            "Copied",
            Some("café\\tab\t\""),
            "café-copy",
        ),
        (
            [mode, "dissimilarity index 60%\n"].concat(),
            "--- a/file with b/side\t\n+++ b/file with b/side\t\n",
            "Modified",
            None,
            "file with b/side",
        ),
    ] {
        assert_pr_error(&run(&header).await, DIFF, "source_failed", BAD_DIFF);
        let patch = format!("{header}{markers}@@ -1 +1 @@\n-old\n+new\n");
        let mut expected = diff_record(path, status, &patch, false, [1, 1]);
        if let Some(old_path) = old_path {
            expected["old_path"] = json!(old_path);
        }
        let observation = run(&patch).await;
        assert_eq!(passed(&observation).records, [expected]);
        assert_pr_page(DIFF, &observation.0);
    }

    let before = added_diff("neighbor", "first");
    let path = "file with b/side";
    let delete = deleted_diff(path, "regular file");
    let add = symlink_diff(path, "target");
    let replacement = [&delete[..], &add].concat();
    let observation = run(&[&before[..], &replacement, empty_add].concat()).await;
    assert_eq!(
        passed(&observation).records,
        [
            diff_record("neighbor", "Added", &before, false, [1, 0]),
            diff_record(path, "Modified", &replacement, false, [1, 1]),
            diff_record("empty", "Added", empty_add, false, [0, 0]),
        ]
    );
    let binary_delete = "diff --git a/file with b/side b/file with b/side\ndeleted file mode 100644\nindex abcd123..0000000\nBinary files a/file with b/side and /dev/null differ\n";
    let mixed = [binary_delete, &add].concat();
    assert_eq!(
        passed(&run(&mixed).await).records,
        [diff_record(path, "Modified", &mixed, true, [1, 0]),]
    );
    let long_delete = deleted_diff(path, &"x".repeat(100_000));
    let long_add = symlink_diff(path, &"é".repeat(50_000));
    for section in [&long_delete, &long_add] {
        assert_eq!(passed(&run(section).await).records[0]["truncated"], false);
    }
    let combined = [long_delete, long_add].concat();
    let observation = run(&combined).await;
    let records = &passed(&observation).records;
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record["status"], "Modified");
    assert_eq!(record["additions"], 1);
    assert_eq!(record["deletions"], 1);
    assert_eq!(record["truncated"], true);
    assert_clipped_prefix(&combined, &record["patch"], 196608);
    assert_pr_page(DIFF, &observation.0);

    for bad in [
        "preamble\n".to_owned() + mode,
        edited.replace("diff --git", "diff --cc"),
        edited.replace("@@ -1,3", "@@ -1,4"),
        adjacent.replace("@@ -2 +2 @@", "@@ -2 +1 @@"),
        adjacent.replace("@@ -2 +2 @@", "@@ -1 +2 @@"),
        adjacent.replace("@@ -1 +1 @@", "@@ -3 +1 @@"),
        adjacent.replace("@@ -1 +1 @@", "@@ -1 +3 @@"),
        anchored.replace("@@ -2,0 +3 @@", "@@ -1,0 +3 @@"),
        anchored.replace("@@ -2 +2,0 @@", "@@ -2 +1,0 @@"),
        edited.replace("@@ -7", "@@ -9007199254740992"),
        edited.replace("\\ No newline at end of file", "\\ No newline"),
        edited.replace("+++ b/é with space", "+++ b/wrong"),
        edited
            .replace("+++ b/é with space\t", "+++ /dev/null")
            .replace("--- a/é with space\t", "--- /dev/null"),
        edited.replace("@@ -7", "@@ -0"),
        mode.replace("new mode 100755", "new file mode 100755"),
        mode.replace("old mode 100644\n", ""),
        mode.replace("new mode 100755", "new mode 100644"),
        empty_add.replace("e69de29", "abcd123"),
        empty_delete.replace("e69de29", "abcd123"),
        empty_add.replace("e69de29", "e69"),
        empty_delete.replace("e69de29", "e69de29f"),
        sha256_add.replace("473a0f4", "473a0f5"),
        empty_add.replace("index 0000000..e69de29\n", ""),
        same_mode.replace("..abcd123", "..abcd124"),
        same_rename.replace("..abcd123", "..abcd124"),
        same_copy.replace("..abcd123", "..abcd124"),
        copy.replace("\\303\\251", "\\377"),
        copy.replace("\\303\\251", "\\000"),
        copy.replace("\\303\\251", "\\q"),
        copy.replace("copy to", "rename to"),
        rename.replace("rename to new and space\n", ""),
        binary.replace("and b/bin differ", "and b/wrong differ"),
        binary_blocks.replace("literal 3\nKcmZQz0000200961", "literal 3\n"),
        format!(
            "{binary}{edited}{}",
            mode.replace("file with b/side", "bin")
        ),
        format!("{delete}{}", added_diff(path, "same type")),
        format!("{add}{delete}"),
        format!("{delete}{before}{add}"),
        format!("{replacement}{add}"),
        format!("{mode}{mode}"),
    ] {
        assert_pr_error(&run(&bad).await, DIFF, "source_failed", BAD_DIFF);
    }
    let off_page = (0..1001)
        .map(|i| added_diff(&format!("file-{i}"), "new"))
        .collect::<String>();
    for bad_tail in [
        added_diff("file-0", "duplicate"),
        "not a patch\n".to_owned(),
    ] {
        assert_pr_error(
            &run(&format!("{off_page}{bad_tail}")).await,
            DIFF,
            "source_failed",
            BAD_DIFF,
        );
    }
}

#[tokio::test]
async fn github_g3_diff_real_runner_stdout_cap() {
    let mut fixture = Fixture::new();
    let order = fixture.pr_order(&SpaceId(SPACE.into()), DIFF);
    let path = "huge";
    let prefix = "g3-private-diff-output";
    // Git blob IDs for the three complete one-line files (including the file's LF).
    let large_diff = |bytes, blob| {
        let overhead = added_diff(path, prefix).len();
        let text = added_diff(path, &format!("{prefix}{}", "x".repeat(bytes - overhead)))
            .replacen("abcd123", blob, 1);
        assert_eq!(text.len(), bytes);
        assert!(text.is_ascii() && text.ends_with('\n'));
        text
    };
    let over = large_diff(2_000_001, "2a8559e");
    let injected = fixture
        .pr_reply(&order, None, Some(diff_answer(&over)))
        .await;
    let assert_large_file = |observation: &(Executed, Option<LoaderViewVerdict>),
                             full_text: &str| {
        let records = &passed(observation).records;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["path"], path);
        assert_eq!(records[0]["status"], "Added");
        assert_eq!(records[0]["additions"], 1);
        assert_eq!(records[0]["deletions"], 0);
        assert_eq!(records[0]["truncated"], true);
        assert_clipped_prefix(full_text, &records[0]["patch"], 196608);
        assert_pr_page(DIFF, &observation.0);
    };
    assert_large_file(&injected, &over);
    for (bytes, blob) in [(1_999_999, "5bd1627"), (2_000_000, "aca4810")] {
        let text = large_diff(bytes, blob);
        let result = fixture.pr_process(DIFF, &text, 0).await;
        assert_large_file(&result, &text);
    }
    let listed = json!([listed_file(
        path,
        "added",
        [1, 0],
        Some("@@ -0,0 +1 @@\n+listed")
    )]);
    let result = fixture
        .pr_processes(DIFF, (&over, 0), (&listed.to_string(), 0))
        .await;
    assert_eq!(
        passed(&result).records[0]["patch"],
        format!("{CHANGED}@@ -0,0 +1 @@\n+listed\n")
    );
    assert!(!result.0.envelope().to_string().contains(prefix));
}

fn diff_cursor(text: &str, index: usize) -> String {
    let hash = "acme/space-repo\0"
        .encode_utf16()
        .chain("42\0".encode_utf16())
        .chain(text.encode_utf16())
        .fold(0x811c9dc5_u32, |hash, unit| {
            (hash ^ u32::from(unit)).wrapping_mul(0x01000193)
        });
    format!("d1.{hash:08x}.{index:07}")
}

fn assert_diff_offer(result: &Executed, expected: Option<&str>) {
    let page = json!({"next_cursor":expected, "truncated":false});
    assert_eq!(result.envelope()["page"], page);
    assert_eq!(result.valid().page.as_ref(), Some(&page));
}

#[tokio::test]
async fn github_g3_diff_encoded_budgets_and_continuation() {
    let fixture = Fixture::new();
    let order = fixture.pr_order(&SpaceId(SPACE.into()), DIFF);
    let run = async |text: &str, cursor: Option<&str>| {
        fixture
            .pr_reply(&order, cursor, Some(diff_answer(text)))
            .await
    };
    let escaped = added_diff("escaped", &"\"\\\t😀".repeat(16_000));
    let observation = run(&escaped, None).await;
    let record = &passed(&observation).records[0];
    assert_clipped_prefix(&escaped, &record["patch"], 196608);
    assert!(record.to_string().len() <= 262144);
    assert_eq!(record["truncated"], true);
    assert_diff_offer(&observation.0, None);

    let mut patches: Vec<_> = (0..5)
        .map(|i| {
            let path = format!("f-{i}");
            let patch = added_diff(&path, &"x".repeat(if i < 4 { 196_440 } else { 0 }));
            (path, patch)
        })
        .collect();
    let records: Vec<_> = patches
        .iter()
        .map(|(path, patch)| diff_record(path, "Added", patch, false, [1, 0]))
        .collect();
    let size_without_padding = json!({"type": DIFF.record, "records": records, "page": {
        "next_cursor": "d1.00000000.0000005", "truncated":false
    }})
    .to_string()
    .len();
    let padding = RESULT_MAX_BYTES - size_without_padding;
    let path = "replacement b/dir";
    let replacement = [deleted_diff(path, "before"), symlink_diff(path, "after")].concat();
    let successor = added_diff("successor", "end");
    for extra in [0, 1] {
        patches[4].1 = added_diff(&patches[4].0, &"x".repeat(padding + extra));
        assert!(charged_bytes(&patches[4].1) <= 196608);
        let source: String = patches
            .iter()
            .map(|(_, patch)| patch.as_str())
            .chain([replacement.as_str(), successor.as_str()])
            .collect();
        let first = run(&source, None).await;
        let count = 5 - extra;
        let expected = diff_cursor(&source, count);
        let records = &passed(&first).records;
        assert_eq!(records.len(), count);
        for (record, (path, patch)) in records.iter().zip(&patches) {
            assert_eq!(*record, diff_record(path, "Added", patch, false, [1, 0]));
        }
        if extra == 0 {
            let LoaderOutput::Returned(text) = &first.0.run.output else {
                unreachable!()
            };
            assert_eq!(text.len(), RESULT_MAX_BYTES);
        } else {
            let mut would_fit = first.0.envelope();
            would_fit["records"]
                .as_array_mut()
                .unwrap()
                .push(diff_record(
                    &patches[4].0,
                    "Added",
                    &patches[4].1,
                    false,
                    [1, 0],
                ));
            assert_eq!(would_fit.to_string().len(), RESULT_MAX_BYTES + 1);
        }
        assert_diff_offer(&first.0, Some(&expected));
        let later = run(&source, Some(&expected)).await;
        let mut remainder: Vec<_> = patches[count..]
            .iter()
            .map(|(path, patch)| diff_record(path, "Added", patch, false, [1, 0]))
            .collect();
        remainder.push(diff_record(path, "Modified", &replacement, false, [1, 1]));
        remainder.push(diff_record("successor", "Added", &successor, false, [1, 0]));
        assert_eq!(passed(&later).records, remainder);
        assert_diff_offer(&later.0, None);
        if extra == 0 {
            let changed = source.replacen("+after\n", "+different\n", 1);
            let message = "Diff continuation is no longer valid; refresh to load the first page.";
            assert_pr_error(
                &run(&changed, Some(&expected)).await,
                DIFF,
                "source_failed",
                message,
            );
            for bad in [
                diff_cursor(&source, 0),
                diff_cursor(&source, 7),
                diff_cursor(&source, 8),
                expected.replace("d1.", "d2."),
                expected[..expected.len() - 1].to_owned(),
            ] {
                assert_pr_error(
                    &run(&source, Some(&bad)).await,
                    DIFF,
                    "source_failed",
                    message,
                );
            }
        }
    }

    let edge: String = (0..1000)
        .map(|i| added_diff(&format!("file-{i}"), "new"))
        .collect();
    let complete = run(&edge, None).await;
    assert_eq!(passed(&complete).records.len(), 1000);
    assert_diff_offer(&complete.0, None);
    let last = added_diff("last", "new");
    let source = edge + &last;
    let first = run(&source, None).await;
    assert_eq!(passed(&first).records.len(), 1000);
    let cursor = diff_cursor(&source, 1000);
    assert_diff_offer(&first.0, Some(&cursor));
    let later = run(&source, Some(&cursor)).await;
    assert_eq!(
        passed(&later).records,
        [diff_record("last", "Added", &last, false, [1, 0])]
    );
    assert_diff_offer(&later.0, None);
}

fn resolved_params(
    resolved: &Resolved<'_>,
    params: Value,
    settings: Option<&str>,
) -> Result<ParamResolution, Problem> {
    let panel_params = serde_json::from_value(params).unwrap();
    let settings = settings.map(|text| parse_space_settings(text.as_bytes()));
    let input = match &settings {
        None => SettingsInput::Missing,
        Some(Ok(settings)) => SettingsInput::Loaded(settings),
        Some(Err(reason)) => SettingsInput::Unusable(reason),
    };
    resolve_params(&resolved.panel_type.params, &panel_params, input)
}

fn space_settings(values: Value) -> String {
    json!({"version": 1, "settings": values}).to_string()
}

#[test]
fn picker_approval_requires_every_read_setting_even_if_it_does_not_affect_the_result() {
    let fixture = Fixture::new();
    let installed = &fixture.store.plugins[0];
    let overlay = BTreeMap::new();
    let settings = json!({
        "github.repo": "acme/other",
        "github.assignee": "@me",
        "github.page_size": 45,
        "paging.page_size": 75,
        "jira.project": "not a project",
        "jira.site": "Jira.Example.test"
    });
    let explicit = json!({"repo": "acme/widgets", "page_size": 10});
    for panel in PANELS {
        let (resolved, kinds) = fixture.resolve(panel).unwrap();
        let execution = |params, settings: Option<&str>| {
            let params = resolved_params(&resolved, params, settings).unwrap();
            ExecutionManifest::from_resolution(SPACE, &resolved, &params, &kinds)
        };
        let new_approval = |manifest: &ExecutionManifest, file: &TrustFile| {
            creation_approval(
                manifest,
                panel,
                &installed.install.hash,
                Origin::User,
                NOW,
                &TrustView {
                    file,
                    overlay: &overlay,
                },
            )
        };
        let bare = execution(json!({}), None);
        assert_eq!(bare.plugin_hash, installed.install.hash);
        assert!(bare.settings.is_empty());
        let approval = new_approval(&bare, &fixture.store.file).unwrap();
        assert_eq!(approval.hash, bare.manifest_hash());
        assert_eq!(approval.origin, Origin::User);
        let already = fixture.store.file.with_approval(approval);
        assert!(new_approval(&bare, &already).is_none());

        let text = space_settings(settings.clone());
        let params = if panel == "action-runs" {
            json!({"repo": "acme/widgets"})
        } else {
            explicit.clone()
        };
        let configured = execution(params, Some(&text));
        assert_ne!(configured.manifest_hash(), bare.manifest_hash());
        let expected = match panel {
            "issues" => json!({
                "github.assignee": "@me", "github.page_size": 45, "paging.page_size": 75,
                "jira.project": "not a project", "jira.site": "Jira.Example.test"
            }),
            "pull-requests" => json!({
                "github.assignee": "@me", "github.page_size": 45, "paging.page_size": 75
            }),
            _ => json!({}),
        };
        assert_eq!(json!(configured.settings), expected);
        let approve_except = |except: Option<&str>| {
            configured
                .settings
                .iter()
                .fold(already.clone(), |file, (key, value)| {
                    if Some(key.as_str()) == except {
                        file
                    } else {
                        file.with_value(ValueApproval {
                            space: SPACE.to_owned(),
                            key: key.clone(),
                            value: value.clone(),
                            at_ms: NOW,
                        })
                    }
                })
        };
        for key in configured.settings.keys() {
            let without = approve_except(Some(key));
            let view = TrustView {
                file: &without,
                overlay: &overlay,
            };
            assert_eq!(
                view.unapproved_settings(&configured),
                std::slice::from_ref(key)
            );
            assert!(
                new_approval(&configured, &without).is_none(),
                "{panel}: {key}"
            );
        }
        let approved_values = approve_except(None);
        let approval = new_approval(&configured, &approved_values).unwrap();
        assert_eq!(approval.hash, configured.manifest_hash());
        assert_eq!(approval.settings, configured.settings);
    }
}

#[tokio::test]
async fn github_minor_upgrade_preserves_refs_but_changes_pins_and_execution_manifests() {
    let old = install(frozen_g1());
    let mut fixture = Fixture::new();
    let old_install = &old.plugins[0].install;
    let new_install = &fixture.store.plugins[0].install;
    assert_eq!(old_install.release.to_string(), "2.0.0");
    assert_eq!(new_install.release.to_string(), "2.5.0");
    assert_ne!(old_install.hash, new_install.hash);

    let pin = |install: &PluginInstall| {
        parse_plugin_lock(
            json!({"version":1,"plugins":{"github":{"release":install.release.to_string(),"hash":install.hash}}})
                .to_string()
                .as_bytes(),
        )
        .unwrap()
    };
    let old_pin = pin(old_install);
    let new_pin = pin(new_install);
    let overlay = BTreeMap::new();
    let settings = space_settings(json!({"github.repo":"acme/space-repo"}));
    let mut old_trust = old.file.as_ref().clone();
    let mut current = Vec::new();
    for panel in PANELS {
        let reference = PluginRef::parse(&format!("github@2/{panel}")).unwrap();
        let old_resolved = resolve(
            &reference,
            SPACE,
            &old.plugins,
            &LockInput::Loaded(&old_pin),
        )
        .unwrap();
        let old_kinds = resolve_panel_kinds(
            &old_resolved,
            SPACE,
            &old.plugins,
            &LockInput::Loaded(&old_pin),
            &fixture.kinds,
        )
        .unwrap();
        let (resolved, kinds) = fixture.resolve(panel).unwrap();
        assert_eq!(old_resolved.panel_type, resolved.panel_type);
        let params = json!({"repo":"acme/panel-repo"});
        let old_params = resolved_params(&old_resolved, params.clone(), Some(&settings)).unwrap();
        let new_params = resolved_params(&resolved, params, Some(&settings)).unwrap();
        let previous =
            ExecutionManifest::from_resolution(SPACE, &old_resolved, &old_params, &old_kinds);
        let next = ExecutionManifest::from_resolution(SPACE, &resolved, &new_params, &kinds);
        assert_ne!(previous.manifest_hash(), next.manifest_hash(), "{panel}");
        let mut expected = next.clone();
        expected.plugin_hash.clone_from(&old_install.hash);
        expected.plugin_release = old_install.release;
        expected.capabilities.retain(|label| {
            label != DETAIL_SOURCE
                && label != REVIEW_SOURCE
                && label != FILES_SOURCE
                && label != BRANCH_SOURCE
                && label != SNIPPET_SOURCE
                && !PR_FILLS.iter().any(|fill| label == fill.source)
        });
        assert_eq!(previous, expected, "{panel}");
        assert_eq!(next.kind.is_none(), panel == "action-runs");

        let approval = creation_approval(
            &previous,
            panel,
            &old_install.hash,
            Origin::User,
            NOW,
            &TrustView {
                file: &old_trust,
                overlay: &overlay,
            },
        )
        .unwrap();
        assert_eq!(approval.hash, previous.manifest_hash());
        old_trust = old_trust.with_approval(approval);
        current.push((previous, next));

        assert_eq!(
            resolve(
                &reference,
                SPACE,
                &fixture.store.plugins,
                &LockInput::Loaded(&old_pin)
            )
            .unwrap_err()
            .1
            .code,
            ProblemCode::LockfileMismatch
        );
        let pinned = resolve(
            &reference,
            SPACE,
            &fixture.store.plugins,
            &LockInput::Loaded(&new_pin),
        )
        .unwrap();
        assert_eq!(pinned.plugin.hash, new_install.hash);
        assert_eq!(pinned.install.release, new_install.release);
    }

    let mut trust = old_trust.with_install(new_install.clone()).unwrap();
    for (previous, next) in current {
        let view = TrustView {
            file: &trust,
            overlay: &overlay,
        };
        assert_eq!(view.approval(&previous.manifest_hash()), Some(Origin::User));
        assert_eq!(
            view.approval(&next.manifest_hash()),
            None,
            "{}",
            next.panel_type
        );
        assert!(creation_approval(
            &next,
            &next.panel_type,
            &old_install.hash,
            Origin::User,
            NOW,
            &view
        )
        .is_none());
        let approval = creation_approval(
            &next,
            &next.panel_type,
            &new_install.hash,
            Origin::User,
            NOW,
            &view,
        )
        .unwrap();
        assert_eq!(approval.hash, next.manifest_hash());
        trust = trust.with_approval(approval);
        assert_eq!(
            (TrustView {
                file: &trust,
                overlay: &overlay
            })
            .approval(&next.manifest_hash()),
            Some(Origin::User)
        );
    }

    let (detail, kinds) = fixture.resolve(DETAIL_PANEL).unwrap();
    assert_eq!(detail.panel_type.title, "Issue detail");
    assert_eq!(detail.panel_type.loader, "issue-detail.js");
    assert_eq!(
        detail.panel_type.refresh,
        RefreshPolicy::Interval { secs: 60 }
    );
    assert_eq!(
        detail.panel_type.kind.as_ref().unwrap().to_string(),
        "combine@1/issue-detail"
    );
    assert!(detail.panel_type.reads.is_none() && detail.panel_type.paging.is_none());
    assert!(detail.panel_type.produces.is_none() && detail.panel_type.params.properties.is_empty());
    assert_eq!(
        kinds.filled.as_ref().unwrap().record_type_name(),
        DETAIL_TYPE
    );
    assert_eq!(
        kinds.reads,
        [ManifestRead::Default {
            key: "selected_issue".to_owned()
        }]
    );
    let params = resolved_params(&detail, json!({}), Some(&settings)).unwrap();
    assert_eq!(
        resolved_params(&detail, json!({"repo":"acme/override"}), Some(&settings))
            .unwrap_err()
            .code,
        ProblemCode::InvalidParams
    );
    let manifest = ExecutionManifest::from_resolution(SPACE, &detail, &params, &kinds);
    assert!(manifest.settings.is_empty() && manifest.params.is_empty());

    let mut settings: Value = serde_json::from_str(&readme_settings()).unwrap();
    let old_cli = parse_host_settings(allowlist(G1_README)).unwrap();
    settings["approvals"] = json!(old_cli
        .entries()
        .iter()
        .map(|entry| (&entry.label, &entry.definition_hash))
        .collect::<BTreeMap<_, _>>());
    let pending = settings.to_string();
    let cli = parse_host_settings(&pending).unwrap();
    let entry = cli.entry(DETAIL_SOURCE).unwrap();
    assert_eq!(cli.state(entry), EntryState::Pending);
    settings["approvals"][DETAIL_SOURCE] = json!(entry.definition_hash);
    let approved = parse_host_settings(&settings.to_string()).unwrap();
    assert_eq!(
        approved.state(approved.entry(DETAIL_SOURCE).unwrap()),
        EntryState::Approved
    );
    let view = TrustView {
        file: &trust,
        overlay: &overlay,
    };
    assert_eq!(
        view.approval(&manifest.manifest_hash()),
        None,
        "CLI approval must not grant panel approval"
    );
    trust = trust.with_approval(
        creation_approval(
            &manifest,
            DETAIL_PANEL,
            &new_install.hash,
            Origin::User,
            NOW,
            &view,
        )
        .unwrap(),
    );
    assert_eq!(
        (TrustView {
            file: &trust,
            overlay: &overlay
        })
        .approval(&manifest.manifest_hash()),
        Some(Origin::User)
    );

    // Run the installed loader through the real broker with the CLI source still pending.
    let runner = Arc::new(FakeSourceRunner::new());
    let broker = SourceBroker::new(SourceParts {
        settings: Arc::new(FixedSettings::loaded(&pending)),
        runner: runner.clone(),
        mcp_runner: Arc::new(NoMcpRunner),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(MonotonicClock::new()),
        wall: Arc::new(FixedClock),
    });
    fixture.engine = QuickJsLoaderEngine::start_with_sources(
        LoaderLimits::default(),
        Arc::new(FixedClock),
        Arc::new(broker),
    );
    let refused = fixture
        .detail(Some(selection(selected_issue(), None)), CliAnswer::denied())
        .await;
    assert_failure(&refused, RunErrorCode::NotApproved);
    assert_eq!(runner.starts(), 0);
}

fn issue(number: u64) -> Value {
    json!({
        "number": number,
        "title": format!("Issue {number}"),
        "state": "OPEN",
        "labels": [{"name": "bug"}, {"name": "help wanted"}],
        "assignees": [{"login": "octocat"}],
        "updatedAt": "2026-12-01T10:00:00Z",
        "url": format!("https://github.com/acme/widgets/issues/{number}"),
    })
}

fn pull(number: u64) -> Value {
    json!({
        "number": number,
        "title": format!("Pull {number}"),
        "state": "OPEN",
        "author": {"login": "octocat"},
        "assignees": [{"login": "hubot"}, {"login": "octocat"}],
        "isDraft": false,
        "reviewDecision": "APPROVED",
        "statusCheckRollup": [],
        "headRefName": "feature/topic",
        "baseRefName": "main",
        "updatedAt": "2026-12-01T11:00:00Z",
        "url": format!("https://github.com/acme/widgets/pull/{number}"),
    })
}

fn items(list: List, count: u64) -> Value {
    Value::Array((1..=count).map(list.item).collect())
}

#[tokio::test]
async fn a_full_default_issue_snapshot_offers_the_next_limit() {
    let fixture = Fixture::new();
    let result = fixture.first(ISSUES, items(ISSUES, 20)).await;
    assert_eq!(
        result.calls,
        [(ISSUES.label.to_owned(), Some(json!({"limit": 20})))]
    );
    assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
    assert_eq!(result.valid().records.len(), 20);
    assert_eq!(
        result.envelope()["page"],
        json!({"next_cursor": "40", "truncated": false})
    );
}

fn assert_page(result: &Executed, list: List, next: Option<&str>, truncated: bool) {
    let expected = json!({"next_cursor": next, "truncated": truncated});
    let envelope = result.envelope();
    assert_eq!(envelope["type"], list.record);
    assert_eq!(envelope["page"], expected);
    assert_eq!(result.valid().page.as_ref(), Some(&expected));
}

fn assert_call(result: &Executed, label: &str, slots: Option<Value>) {
    assert_eq!(result.calls, [(label.to_owned(), slots)]);
}

fn assert_no_dispatch(fixture: &Fixture) {
    assert!(fixture.sources.calls.lock().unwrap().is_empty());
    assert!(fixture.sources.answer.lock().unwrap().is_none());
}

fn assert_failure(result: &Executed, code: RunErrorCode) -> &RunFailure {
    let RunReport::Failed(failure) = &result.report else {
        panic!("expected {code:?}, got {:?}", result.report);
    };
    assert_eq!(failure.code, code, "{failure:?}");
    failure
}

fn assert_list_error(result: &Executed, list: List, label: &str, code: &str) -> String {
    assert_page(result, list, None, false);
    let envelope = result.envelope();
    let message = envelope["errors"][0]["message"].as_str().unwrap();
    assert_eq!(
        envelope,
        json!({
            "type": list.record,
            "records": [],
            "page": {"next_cursor": null, "truncated": false},
            "errors": [{"source": label, "code": code, "message": message}]
        })
    );
    let valid = result.valid();
    assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors);
    assert!(valid.records.is_empty());
    assert_eq!(
        valid.errors,
        envelope["errors"].as_array().unwrap().as_slice()
    );
    message.to_owned()
}

const DETAIL_URL: &str = "https://GitHub.com/Other/Widgets/issues/42";
const DETAIL_UPDATED: &str = "2024-02-29T10:30:00.123456789+02:00";
const DETAIL_BODY: &str = "Read the [guide](https://example.org/guide).";

fn selected_issue() -> Value {
    json!({"backend":"github", "site":"github.com", "scope":"OTHER/Widgets", "id":"42"})
}

fn selection(value: Value, last: Option<&str>) -> SelectionContext {
    SelectionContext {
        state: BTreeMap::from([("selected_issue".to_owned(), value)]),
        last: last.map(str::to_owned),
    }
}

fn gh_detail() -> Value {
    json!({
        "number": 42, "title": "The selected issue", "state": "OPEN",
        "assignees": [{"login":"octocat"}], "labels": [{"name":"bug"}],
        "updatedAt": DETAIL_UPDATED, "url": DETAIL_URL,
        "body": DETAIL_BODY, "comments": []
    })
}

fn gh_comment(author: &str, created: &str, body: &str) -> Value {
    json!({"author":{"login":author}, "createdAt":created, "body":body})
}

fn detail_comment(author: &str, created: &str, body: &str) -> Value {
    json!({"author":author, "created_at":created, "body_markdown":body})
}

fn detail_record(result: &Executed) -> &Value {
    let valid = result.valid();
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    assert!(valid.errors.is_empty() && valid.page.is_none());
    let [detail] = valid.records.as_slice() else {
        panic!(
            "expected one issue detail, got {} records",
            valid.records.len()
        );
    };
    assert_eq!(result.envelope()["type"], DETAIL_TYPE);
    detail
}

#[tokio::test]
async fn github_issue_detail_for_another_repository() {
    let fixture = Fixture::new();
    let mut data = gh_detail();
    data["comments"] = json!([gh_comment("octocat", DETAIL_UPDATED, DETAIL_BODY)]);
    for (native, state) in [("OPEN", "Open"), ("CLOSED", "Closed"), ("cLoSeD", "Closed")] {
        data["state"] = json!(native);
        let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
        assert_eq!(
            detail_record(&result),
            &json!({
                "issue": {
                    "ref": {"backend":"github", "site":"github.com", "scope":"other/widgets", "id":"42"},
                    "title": "The selected issue", "state": state, "native_state": native,
                    "url": DETAIL_URL, "assignees": ["octocat"], "labels": ["bug"], "updated_at": DETAIL_UPDATED
                },
                "body_markdown": DETAIL_BODY,
                "comments": [detail_comment("octocat", DETAIL_UPDATED, DETAIL_BODY)],
                "comments_coverage": "All comments shown"
            })
        );
        assert!(result.envelope().get("as_of").is_none());
        assert_eq!(result.valid().as_of, format_rfc3339_ms(NOW - 1_000));
    }
}

#[tokio::test]
async fn github_issue_detail_distinguishes_absent_empty_restored_and_incompatible_selection() {
    let fixture = Fixture::new();
    let mut snapshots = vec![None, Some(SelectionContext::default())];
    for (key, value) in [
        ("backend", "jira"),
        ("site", "github.example.org"),
        ("scope", "github.com/other/widgets"),
        ("scope", "other/.."),
        ("id", "042"),
        ("id", "+42"),
        ("id", "0"),
        ("id", "2147483648"),
    ] {
        let mut invalid = selected_issue();
        invalid[key] = json!(value);
        snapshots.push(Some(selection(invalid, Some("selected_issue"))));
    }
    for snapshot in snapshots {
        let result = fixture.detail(snapshot.clone(), CliAnswer::denied()).await;
        assert!(result.calls.is_empty(), "{snapshot:?}: {:?}", result.calls);
        assert_eq!(
            result.envelope(),
            json!({"type": DETAIL_TYPE, "records":[]}),
            "{snapshot:?}"
        );
        assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
        assert!(result.valid().records.is_empty() && result.valid().errors.is_empty());
    }
    let restored = fixture
        .detail(
            Some(selection(selected_issue(), None)),
            gh_json(DETAIL_SOURCE, &gh_detail()),
        )
        .await;
    assert_call(
        &restored,
        DETAIL_SOURCE,
        Some(json!({"number":42,"repo":"github.com/other/widgets"})),
    );
    assert_eq!(detail_record(&restored)["issue"]["ref"]["id"], "42");

    let mut upper = selected_issue();
    upper["backend"] = json!("GitHub");
    upper["site"] = json!("GITHUB.COM");
    let mixed = fixture
        .detail(
            Some(selection(upper, Some("selected_issue"))),
            gh_json(DETAIL_SOURCE, &gh_detail()),
        )
        .await;
    assert_eq!(mixed.calls, restored.calls);
    assert_eq!(detail_record(&mixed), detail_record(&restored));
}

#[tokio::test]
async fn github_issue_detail_maps_complete_comments_in_order() {
    let fixture = Fixture::new();
    let mut data = gh_detail();
    let earlier = "2024-02-28T07:01:00Z";
    let later = "2024-02-29T18:00:00.1234Z";
    data["comments"] = json!([
        gh_comment("octocat", later, DETAIL_BODY),
        gh_comment("", earlier, "**A deleted account**"),
        gh_comment("hubot", later, "")
    ]);
    data["comments"][0]["isMinimized"] = json!(false);
    let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
    let detail = detail_record(&result);
    assert_eq!(
        detail["comments"],
        json!([
            detail_comment("octocat", later, DETAIL_BODY),
            detail_comment("Unknown author", earlier, "**A deleted account**"),
            detail_comment("hubot", later, "")
        ])
    );
    assert!(detail.get("comments_total").is_none());
    assert_eq!(detail["comments_coverage"], "All comments shown");
}

#[tokio::test]
async fn github_issue_detail_with_empty_optional_arrays() {
    let fixture = Fixture::new();
    let mut data = gh_detail();
    data["body"] = json!("");
    for empty in [Value::Null, json!([])] {
        for key in ["assignees", "labels", "comments"] {
            data[key] = empty.clone();
        }
        let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
        let detail = detail_record(&result);
        assert_eq!(detail["issue"]["assignees"], json!([]));
        assert_eq!(detail["issue"]["labels"], json!([]));
        assert_eq!(detail["body_markdown"], "");
        assert_eq!(detail["comments"], json!([]));
        assert!(detail.get("comments_total").is_none());
        assert_eq!(detail["comments_coverage"], "All comments shown");
    }
    data.as_object_mut().unwrap().remove("comments");
    let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
    assert_invalid_detail(&result);
}

fn assert_invalid_detail(result: &Executed) {
    assert_detail_error(
        result,
        "source_failed",
        "gh returned invalid issue detail data",
    );
}

fn assert_detail_error(result: &Executed, code: &str, message: &str) {
    let errors = json!([{"source":DETAIL_SOURCE, "code":code, "message":message}]);
    assert_eq!(
        result.envelope(),
        json!({"type":DETAIL_TYPE, "records":[], "errors":errors})
    );
    let valid = result.valid();
    assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors);
    assert!(valid.records.is_empty());
    assert_eq!(&valid.errors, errors.as_array().unwrap());
}

/// gh gives every comment an ID and a link, but one without a usable one is shown all the same.
#[tokio::test]
async fn github_details_name_their_comments() {
    let fixture = Fixture::new();
    let link = "https://github.com/acme/space-repo/issues/42#issuecomment-7";
    let named = |id: Value, url: Value| {
        let mut comment = gh_comment("octocat", DETAIL_UPDATED, "body");
        (comment["id"], comment["url"]) = (id, url);
        comment
    };
    let comments = json!([
        named(json!("IC_kwDO-1_a="), json!(link)),
        named(json!("IC_2"), json!("https://example.com/1")),
        named(json!(3), json!("https://github.com/a b")),
        named(json!(""), json!("http://github.com/acme")),
        named(json!("x".repeat(513)), Value::Null),
        named(
            json!("a\nb"),
            json!(format!("https://github.com/{}", "a".repeat(1025)))
        ),
        gh_comment("octocat", DETAIL_UPDATED, "body"),
        // The record's check refuses the first and takes the second only in lower case.
        named(json!("IC_8"), json!(format!("{link}%"))),
        named(
            json!("IC_9"),
            json!(link.replace("https://github", "HTTPS://GitHub"))
        )
    ]);
    let plain = || detail_comment("octocat", DETAIL_UPDATED, "body");
    let mut whole = plain();
    (whole["id"], whole["url"]) = (json!("IC_kwDO-1_a="), json!(link));
    let mut no_link = plain();
    no_link["id"] = json!("IC_2");
    let mut broken = plain();
    broken["id"] = json!("IC_8");
    let mut loud = whole.clone();
    loud["id"] = json!("IC_9");
    let expected = json!([
        whole,
        no_link,
        plain(),
        plain(),
        plain(),
        plain(),
        plain(),
        broken,
        loud
    ]);

    let mut issue = gh_detail();
    issue["comments"] = comments.clone();
    let result = fixture
        .selected_detail(gh_json(DETAIL_SOURCE, &issue))
        .await;
    assert_eq!(detail_record(&result)["comments"], expected);

    let order = fixture.pr_order(&SpaceId(SPACE.into()), PR_DETAIL);
    let mut pull = pr_export("Acme/Space-Repo");
    pull["comments"] = comments;
    let observation = fixture
        .pr_reply(&order, None, Some(gh_json(PR_DETAIL.source, &pull)))
        .await;
    assert_eq!(passed(&observation).records[0]["comments"], expected);
}

#[tokio::test]
async fn github_issue_detail_omits_individually_oversized_comments() {
    let fixture = Fixture::new();
    let mut data = gh_detail();
    let long_author = "🧪".repeat(1025);
    let long_body = "\"".repeat(8193);
    data["comments"] = json!([
        gh_comment("first", DETAIL_UPDATED, DETAIL_BODY),
        gh_comment(&long_author, DETAIL_UPDATED, "Body from oversized author"),
        gh_comment("third", DETAIL_UPDATED, &long_body),
        gh_comment("last", DETAIL_UPDATED, "Kept whole")
    ]);
    let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
    let detail = detail_record(&result);
    assert_eq!(detail["comments_total"], 4);
    assert_eq!(
        detail["comments"],
        json!([
            detail_comment("first", DETAIL_UPDATED, DETAIL_BODY),
            detail_comment("last", DETAIL_UPDATED, "Kept whole")
        ])
    );
}

#[tokio::test]
async fn github_issue_detail_omits_comments_at_the_count_cap() {
    let fixture = Fixture::new();
    let mut data = gh_detail();
    let bodies = (1..=101)
        .map(|i| format!("Comment {i}"))
        .collect::<Vec<_>>();
    data["comments"] = json!(bodies
        .iter()
        .map(|body| gh_comment("octocat", DETAIL_UPDATED, body))
        .collect::<Vec<_>>());
    let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
    let detail = detail_record(&result);
    assert_eq!(detail["comments_total"], 101);
    assert_eq!(
        detail["comments"],
        json!(bodies[..100]
            .iter()
            .map(|body| detail_comment("octocat", DETAIL_UPDATED, body))
            .collect::<Vec<_>>())
    );
}

#[tokio::test]
async fn github_issue_detail_omits_comments_at_the_compact_cap() {
    const CAP: usize = 262144;
    let fixture = Fixture::new();
    let mut data = gh_detail();
    let escaped = "🧪é\"\\\u{0001}";
    let body = escaped.repeat(4090);
    data["body"] = json!(body);
    let empty = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
    let mut expected = detail_record(&empty).clone();
    assert_eq!(expected["body_markdown"], body);

    let mut bodies = (1..=12)
        .map(|i| format!("Comment {i}: {}", escaped.repeat(938)))
        .collect::<Vec<_>>();
    expected["comments"] = json!(bodies
        .iter()
        .map(|body| detail_comment("octocat", DETAIL_UPDATED, body))
        .collect::<Vec<_>>());

    // Make the next intact comment fit exactly with no total, but overflow with the total.
    // A list that isn't complete carries the total in place of the coverage.
    expected
        .as_object_mut()
        .unwrap()
        .remove("comments_coverage");
    let mut with_next = expected.clone();
    with_next["comments"]
        .as_array_mut()
        .unwrap()
        .push(detail_comment("octocat", DETAIL_UPDATED, ""));
    let left = CAP - with_next.to_string().len();
    assert!((1..=16384).contains(&left));
    let next = "x".repeat(left);
    with_next["comments"][12]["body_markdown"] = json!(next);
    assert_eq!(with_next.to_string().len(), CAP);
    bodies.extend([
        next,
        "Small, but after the first comment that cannot fit".to_owned(),
    ]);
    data["comments"] = json!(bodies
        .iter()
        .map(|body| gh_comment("octocat", DETAIL_UPDATED, body))
        .collect::<Vec<_>>());
    expected["comments_total"] = json!(bodies.len());
    with_next["comments_total"] = expected["comments_total"].clone();
    assert!(with_next.to_string().len() > CAP);

    let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
    let detail = detail_record(&result);
    assert!(detail.to_string().len() <= CAP);
    assert_eq!(detail, &expected);
}

/// A total is 21 bytes shorter than the coverage it replaces, so a list just over the cap with the
/// coverage would fit whole with a total, which the daemon refuses (#368).
#[tokio::test]
async fn github_issue_detail_never_counts_only_the_comments_it_shows() {
    const CAP: usize = 262144;
    let fixture = Fixture::new();
    let mut data = gh_detail();
    data["body"] = json!("b".repeat(65_000));
    let with_last = |data: &mut Value, last: usize| {
        let mut comments = vec![gh_comment("octocat", DETAIL_UPDATED, &"c".repeat(15_000)); 12];
        comments.push(gh_comment("octocat", DETAIL_UPDATED, &"d".repeat(last)));
        data["comments"] = json!(comments);
    };
    with_last(&mut data, 1);
    let small = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
    let size = detail_record(&small).to_string().len();
    for (over, shown) in [(0, 13), (1, 12), (21, 12)] {
        with_last(&mut data, 1 + CAP + over - size);
        let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
        let detail = detail_record(&result);
        assert_eq!(
            detail["comments"].as_array().unwrap().len(),
            shown,
            "{over}"
        );
        if over == 0 {
            assert_eq!(detail.to_string().len(), CAP);
            assert_eq!(detail["comments_coverage"], "All comments shown");
        } else {
            assert_eq!(detail["comments_total"], 13, "{over}");
        }
    }
}

#[tokio::test]
async fn github_issue_detail_rejects_a_malformed_comment_after_the_cap() {
    let fixture = Fixture::new();
    let mut data = gh_detail();
    let mut comments = vec![gh_comment("octocat", DETAIL_UPDATED, DETAIL_BODY); 100];
    let mut malformed = gh_comment("octocat", DETAIL_UPDATED, DETAIL_BODY);
    malformed["body"] = json!(false);
    comments.push(malformed);
    data["comments"] = json!(comments);
    let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
    assert_invalid_detail(&result);
}

#[tokio::test]
async fn github_issue_detail_clips_issue_text_and_budgets_embedded_tags() {
    let fixture = Fixture::new();
    let mut data = gh_detail();
    let escaped = "🧪é\"\\\u{0001}";
    let mixed = format!("{escaped}\n");
    let text = mixed.repeat(3000);
    let tag = escaped.repeat(257);
    let wide = "w".repeat(4096);
    let label = "l".repeat(3000);
    data["title"] = json!(text);
    data["body"] = json!(text);
    data["assignees"] = json!([{"login":tag}, {"login":wide}, {"login":"would fit"}]);
    data["labels"] = json!([{"name":label}, {"name":wide}, {"name":"would fit"}]);
    let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
    let detail = detail_record(&result);
    let issue = &detail["issue"];
    let title = format!("{}🧪é", mixed.repeat(23));
    let body = format!("{}{escaped}", mixed.repeat(2978));
    let kept_tag = escaped.repeat(256);
    assert_eq!(issue["title"], title);
    assert_eq!(detail["body_markdown"], body);
    assert_eq!(issue["assignees"], json!([kept_tag]));
    assert_eq!(issue["labels"], json!([label]));
    for (raw, prefix, limit) in [
        (&text, &title, 512),
        (&text, &body, 65536),
        (&tag, &kept_tag, 4096),
    ] {
        let next = raw.strip_prefix(prefix).unwrap().chars().next().unwrap();
        assert!(encoded_content_bytes(prefix) <= limit);
        assert!(encoded_content_bytes(&format!("{prefix}{next}")) > limit);
    }
    assert_eq!(
        issue["ref"],
        json!({"backend":"github","site":"github.com","scope":"other/widgets","id":"42"})
    );
    assert_eq!(issue["state"], "Open");
    assert_eq!(issue["native_state"], "OPEN");
    assert_eq!(issue["url"], DETAIL_URL);
    assert_eq!(issue["updated_at"], DETAIL_UPDATED);
    assert!(issue.to_string().len() <= RECORD_MAX_BYTES);
    for key in ["assignees", "labels"] {
        let mut over = issue.clone();
        let tags = over[key].as_array_mut().unwrap();
        tags.push(json!(wide));
        assert!(over.to_string().len() > RECORD_MAX_BYTES);
        over[key][1] = json!("would fit");
        assert!(over.to_string().len() <= RECORD_MAX_BYTES);
    }

    let mut data = gh_detail();
    let tags = (1..=65).map(|i| format!("tag-{i}")).collect::<Vec<_>>();
    data["assignees"] = json!(tags
        .iter()
        .map(|tag| json!({"login":tag}))
        .collect::<Vec<_>>());
    data["labels"] = json!(tags
        .iter()
        .map(|tag| json!({"name":tag}))
        .collect::<Vec<_>>());
    let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
    let issue = &detail_record(&result)["issue"];
    assert_eq!(issue["assignees"], json!(tags[..64]));
    assert_eq!(issue["labels"], json!(tags[..64]));
    assert!(issue.to_string().len() < RECORD_MAX_BYTES);
}

#[tokio::test]
async fn github_issue_detail_reports_source_refusal_or_bad_payload() {
    let fixture = Fixture::new();
    let denied = fixture.selected_detail(CliAnswer::denied()).await;
    assert_failure(&denied, RunErrorCode::NotApproved);
    assert!(matches!(denied.run.output, LoaderOutput::Failed(_)));

    for (error, detail, code, message) in [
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
            "gh is waiting out its backoff",
        ),
        (
            CliErrorCode::SourceFailed,
            "the command exited with status 4",
            "auth_required",
            "gh isn't signed in to GitHub on this host: run gh auth login",
        ),
        (
            CliErrorCode::SourceFailed,
            "not found: private/issue",
            "source_failed",
            "gh couldn't fetch issue detail",
        ),
        (
            CliErrorCode::SourceFailed,
            "the output isn't valid JSON",
            "source_failed",
            "gh couldn't fetch issue detail",
        ),
        (
            CliErrorCode::BadArgs,
            "slot repo refused some payload",
            "source_failed",
            "gh couldn't fetch issue detail",
        ),
    ] {
        let answer = CliAnswer::refused(DETAIL_SOURCE, error, detail.to_owned());
        let result = fixture.selected_detail(answer).await;
        assert_detail_error(&result, code, message);
    }

    for url in [
        "https://github.com/Other/Widgets/pull/42",
        "https://github.example.org/Other/Widgets/issues/42",
        "https://github.com/Acme/Space-Repo/issues/42",
        "https://github.com/Other/Widgets/issues/43",
        "https://github.com/Other/Widgets/issues/042",
        "https://github.com@elsewhere.test/Other/Widgets/issues/42",
        "https://octocat@github.com/Other/Widgets/issues/42",
        "https://github.com:443/Other/Widgets/issues/42",
        "http://github.com/Other/Widgets/issues/42",
        "https://github.com/Other/%57idgets/issues/42",
        "https://github.com/Other/Widgets/issues/42?foo=1",
        "https://github.com/Other/Widgets/issues/42#foo",
        "https://github.com/Other/Widgets/issues/42/",
        "https://github.com/Other/Widgets/issues/42\n",
    ] {
        let mut data = gh_detail();
        data["url"] = json!(url);
        let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
        assert_invalid_detail(&result);
    }
    for (key, value) in [
        ("number", json!(43)),
        ("number", json!("42")),
        ("number", json!(42.5)),
        ("title", json!(false)),
        ("state", json!("MERGED")),
        ("assignees", json!([{"login":""}])),
        ("labels", json!([{"name":12}])),
        ("updatedAt", json!("2026-02-29T12:30:00Z")),
        ("updatedAt", json!("0001-01-01T00:00:00Z")),
        ("updatedAt", json!("2016-12-31T23:59:60Z")),
        ("updatedAt", json!("2024-02-29T10:30:00.1234567890Z")),
        ("updatedAt", json!("2024-02-29T10:30:00+24:00")),
        ("body", Value::Null),
        ("comments", json!({"nodes":[]})),
        (
            "comments",
            json!([{"author":"octocat","createdAt":DETAIL_UPDATED,"body":"invalid author"}]),
        ),
        (
            "comments",
            json!([{"author":{"login":null},"createdAt":DETAIL_UPDATED,"body":"invalid login"}]),
        ),
        (
            "comments",
            json!([gh_comment(
                "octocat",
                "2024-02-30T10:30:00Z",
                "invalid date"
            )]),
        ),
    ] {
        let mut data = gh_detail();
        data[key] = value;
        let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
        assert_invalid_detail(&result);
    }
    for key in gh_detail().as_object().unwrap().keys() {
        let mut data = gh_detail();
        data.as_object_mut().unwrap().remove(key);
        let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
        assert_invalid_detail(&result);
    }
    for data in [Value::Null, json!([gh_detail()])] {
        let result = fixture.selected_detail(gh_json(DETAIL_SOURCE, &data)).await;
        assert_invalid_detail(&result);
    }

    // The surrogate lies past the title's retained prefix, but must still be refused.
    let mut data = gh_detail();
    data["title"] = json!(format!("{}SURROGATE", "x".repeat(512)));
    let answer = CliAnswer::value(
        DETAIL_SOURCE,
        CliValue::Json(data.to_string().replace("SURROGATE", r"\ud800").into()),
        NOW - 1000,
        TraceOutcome::Ok,
    );
    let result = fixture.selected_detail(answer).await;
    assert_invalid_detail(&result);
}

#[tokio::test]
async fn the_installed_loaders_route_every_allowlist_form() {
    let fixture = Fixture::new();
    let allowlist = parse_host_settings(&readme_settings()).unwrap();
    let mut seen = BTreeSet::new();
    for (panel, base, words) in CLI_BASES {
        let paged = panel != "action-runs";
        let assignees = ["", "@me", "octocat", "none"];
        for &assignee in if paged {
            &assignees[..]
        } else {
            &assignees[..1]
        } {
            let filter = match assignee {
                "" => "",
                "none" => "-unassigned",
                _ => "-assigned",
            };
            for repo in ["", "Acme/Widgets"] {
                // An explicit empty parameter must win over the corresponding space setting.
                let mut settings =
                    json!({"github.repo": if repo.is_empty() { "acme/other" } else { repo }});
                let mut params = json!({});
                if repo.is_empty() {
                    params["repo"] = json!("");
                }
                if paged {
                    settings["github.assignee"] =
                        json!(if assignee.is_empty() { "@me" } else { assignee });
                    if assignee.is_empty() {
                        params["assignee"] = json!("");
                    }
                }
                let label = format!(
                    "{base}{filter}{}",
                    if repo.is_empty() { "" } else { "-repo" }
                );
                let result = fixture
                    .run_resolved_panel(
                        panel,
                        params,
                        Some(&space_settings(settings)),
                        None,
                        gh_json(&label, &json!([])),
                    )
                    .await
                    .unwrap();
                let mut expected_argv: Vec<_> = words
                    .iter()
                    .map(|&word| if word == "{limit}" { "20" } else { word })
                    .collect();
                let mut slots = json!({});
                if paged {
                    slots["limit"] = json!(20);
                }
                match filter {
                    "-assigned" => {
                        expected_argv.extend(["--assignee", assignee]);
                        slots["assignee"] = json!(assignee);
                    }
                    "-unassigned" => expected_argv.extend(["--search", "no:assignee"]),
                    _ => {}
                }
                if !repo.is_empty() {
                    expected_argv.extend(["--repo", repo]);
                    slots["repo"] = json!(repo);
                }
                let slots = (slots != json!({})).then_some(slots);
                assert_call(&result, &label, slots);
                assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
                let (called_label, called_slots) = &result.calls[0];
                let args = called_slots.as_ref().map(Value::to_string);
                let argv = allowlist
                    .entry(called_label)
                    .unwrap()
                    .resolve(args.as_deref())
                    .unwrap();
                assert_eq!(argv, expected_argv, "{label}");
                seen.insert(label);
            }
        }
    }
    assert_eq!(seen.len(), 14);
}

#[tokio::test]
async fn both_lists_resolve_page_size_in_all_four_precedence_tiers() {
    let fixture = Fixture::new();
    let cases = [
        (json!({}), json!({}), 20),
        (json!({}), json!({"paging.page_size": 31}), 31),
        (json!({}), json!({"github.page_size": 42}), 42),
        (json!({"page_size": 53}), json!({}), 53),
        (
            json!({}),
            json!({"github.page_size": 42, "paging.page_size": 31}),
            42,
        ),
        (
            json!({"page_size": 53}),
            json!({"paging.page_size": 31}),
            53,
        ),
        (
            json!({"page_size": 53}),
            json!({"github.page_size": 42}),
            53,
        ),
        (
            json!({"page_size": 53}),
            json!({"github.page_size": 42, "paging.page_size": 31}),
            53,
        ),
        (json!({"page_size": 1}), json!({}), 1),
        (json!({}), json!({"paging.page_size": 200}), 200),
        // Explicit bound parameters bypass their own (otherwise invalid) setting values.
        (
            json!({"github_page_size": 11, "shared_page_size": 12}),
            json!({"github.page_size": "bad", "paging.page_size": false}),
            11,
        ),
    ];
    for list in LISTS {
        for (params, settings, limit) in &cases {
            let result = fixture
                .run_resolved_panel(
                    list.panel,
                    params.clone(),
                    Some(&space_settings(settings.clone())),
                    None,
                    gh_json(list.label, &json!([])),
                )
                .await
                .unwrap();
            assert_call(&result, list.label, Some(json!({"limit": limit})));
            assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
            assert!(result.valid().records.is_empty());
            assert_page(&result, list, None, false);
        }
    }
}

#[tokio::test]
async fn invalid_page_sizes_including_losing_bindings_stop_dispatch() {
    let fixture = Fixture::new();
    for list in LISTS {
        for bad in [json!(0), json!(201), json!(1.5), json!("20"), json!(false)] {
            for (parameter, key) in PAGE_PARAMS {
                let (params, settings, from) = match key {
                    None => (json!({"page_size": bad}), None, ParamLevel::Panel),
                    Some(key) => (
                        json!({"page_size": 17}),
                        Some(space_settings(json!({key: bad}))),
                        ParamLevel::Setting,
                    ),
                };
                let problem = fixture
                    .run_resolved_panel(
                        list.panel,
                        params,
                        settings.as_deref(),
                        None,
                        CliAnswer::denied(),
                    )
                    .await
                    .unwrap_err();
                assert_eq!(problem.code, ProblemCode::InvalidParams);
                assert_eq!(problem.param.as_deref(), Some(parameter));
                assert_eq!(problem.setting.as_deref(), key);
                assert_eq!(problem.level, Some(from));
                assert_no_dispatch(&fixture);
            }
        }
    }
}

#[tokio::test]
async fn both_lists_grow_ordered_replacement_snapshots_until_the_cap() {
    let fixture = Fixture::new();
    for list in LISTS {
        let default: Vec<_> = (1..=10).map(|step| step * 20).collect();
        for (params, limits, short_last) in [
            (json!({}), default.as_slice(), false),
            (json!({"page_size": 75}), &[75, 150, 200][..], false),
            (json!({"page_size": 75}), &[75, 150, 200][..], true),
            (json!({"page_size": 200}), &[200][..], false),
            (json!({"page_size": 1}), &[1, 2][..], true),
        ] {
            let mut offered = None;
            for (index, &limit) in limits.iter().enumerate() {
                let next = limits.get(index + 1).map(u64::to_string);
                let count = if next.is_none() && short_last {
                    limit - 1
                } else {
                    limit
                };
                let mut response = items(list, count);
                // Keep provider order even when it's not sorted by the Ref id.
                response.as_array_mut().unwrap().reverse();
                let result = fixture
                    .run_resolved_panel(
                        list.panel,
                        params.clone(),
                        None,
                        offered.as_deref(),
                        gh_json(list.label, &response),
                    )
                    .await
                    .unwrap();
                assert_call(&result, list.label, Some(json!({"limit": limit})));
                assert_page(&result, list, next.as_deref(), count == 200);
                assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
                let ids: Vec<_> = result
                    .valid()
                    .records
                    .iter()
                    .map(|r| r["ref"]["id"].as_str().unwrap())
                    .collect();
                assert_eq!(
                    ids,
                    (1..=count)
                        .rev()
                        .map(|id| id.to_string())
                        .collect::<Vec<_>>()
                );
                assert!(result
                    .valid()
                    .records
                    .iter()
                    .all(|record| record.to_string().len() <= RECORD_MAX_BYTES));
                let LoaderOutput::Returned(text) = &result.run.output else {
                    unreachable!()
                };
                assert!(text.len() <= RESULT_MAX_BYTES);
                offered = result.envelope()["page"]["next_cursor"]
                    .as_str()
                    .map(str::to_owned);
            }
        }
    }
}

#[tokio::test]
async fn invalid_raw_page_sizes_and_cursors_fail_before_calling_gh() {
    let fixture = Fixture::new();
    for list in LISTS {
        for parameter in PAGE_PARAMS.map(|(name, _)| name) {
            let result = fixture
                .run_raw_loader(
                    list.panel,
                    json!({parameter: "20"}),
                    None,
                    CliAnswer::denied(),
                )
                .await;
            assert_list_error(&result, list, list.label, "source_failed");
            assert!(result.calls.is_empty());
        }
        for cursor in ["", "020", "40.0", "30", "20", "201", " 40", "40\n", "2e2"] {
            let result = fixture
                .run_raw_loader(list.panel, json!({}), Some(cursor), CliAnswer::denied())
                .await;
            assert_list_error(&result, list, list.label, "source_failed");
            assert!(result.calls.is_empty(), "{cursor:?}");
        }
        let first = fixture
            .run_raw_loader(
                list.panel,
                json!({}),
                None,
                gh_json(list.label, &items(list, 20)),
            )
            .await;
        assert_call(&first, list.label, Some(json!({"limit": 20})));
        assert_page(&first, list, Some("40"), false);
    }
}

fn workflow_run(id: u64, status: &str, conclusion: &str, started: &str) -> Value {
    json!({
        "databaseId": id, "workflowName": "verify", "headBranch": "main", "event": "push",
        "status": status, "conclusion": conclusion, "startedAt": started,
        "url": format!("https://github.com/acme/widgets/actions/runs/{id}"),
    })
}

#[tokio::test]
async fn action_runs_keeps_unpaged_rows_and_ignores_unbound_settings() {
    let fixture = Fixture::new();
    let response = json!([
        workflow_run(46_973_508_158, "queued", "", "0001-01-01T00:00:00Z"),
        workflow_run(2, "in_progress", "", "2026-12-01T12:00:00Z"),
        workflow_run(3, "completed", "success", "2026-12-01T11:00:00Z"),
        workflow_run(4, "completed", "timed_out", "2026-12-01T10:00:00Z"),
    ]);
    let settings = space_settings(json!({
        "github.assignee": true, "paging.page_size": "invalid", "github.page_size": 0,
        "jira.project": 23, "jira.site": false,
    }));
    let result = fixture
        .run_resolved_panel(
            "action-runs",
            json!({}),
            Some(&settings),
            None,
            gh_json("github-runs", &response),
        )
        .await
        .unwrap();
    assert_call(&result, "github-runs", None);
    let valid = result.valid();
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    assert_eq!(valid.as_of, format_rfc3339_ms(NOW - 1_000));
    assert_eq!(valid.page, None);
    assert!(result.envelope().is_array());
    assert_eq!(
        valid.records[0],
        json!({
            "key": "run-46973508158",
            "url": "https://github.com/acme/widgets/actions/runs/46973508158",
            "cells": {"workflow": "verify", "branch": "main", "event": "push", "status": "Queued",
                      "started": null, "link": "https://github.com/acme/widgets/actions/runs/46973508158"}
        })
    );
    let statuses: Vec<_> = valid
        .records
        .iter()
        .map(|r| r["cells"]["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["Queued", "In progress", "Success", "Timed out"]);
    assert_eq!(valid.records[2]["cells"]["started"], "2026-12-01T11:00:00Z");
}

#[tokio::test]
async fn fifty_large_action_runs_still_fit_the_row_and_result_caps() {
    let fixture = Fixture::new();
    let long = "🐛é\"\\\u{1}".repeat(300);
    let runs: Vec<_> = (1..=50)
        .map(|n| {
            let mut run = workflow_run(n, "completed", "success", "2026-12-01T10:00:00Z");
            run["workflowName"] = json!(long);
            run["headBranch"] = json!("b".repeat(300));
            run
        })
        .collect();
    let result = fixture
        .run_resolved_panel(
            "action-runs",
            json!({}),
            None,
            None,
            gh_json("github-runs", &json!(runs)),
        )
        .await
        .unwrap();
    let valid = result.valid();
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    assert_eq!(valid.records.len(), 50);
    assert!(valid.page.is_none());
    let LoaderOutput::Returned(text) = &result.run.output else {
        unreachable!()
    };
    assert!(text.len() <= RESULT_MAX_BYTES);
    for record in &valid.records {
        assert!(record.to_string().len() <= RECORD_MAX_BYTES);
        assert_cut(&long, record["cells"]["workflow"].as_str().unwrap(), 1024);
    }
}

#[tokio::test]
async fn action_runs_has_no_assignee_form() {
    let fixture = Fixture::new();
    for assignee in ["@me", "octocat", "none"] {
        for repo in ["", "acme/widgets"] {
            let (label, slots) = if repo.is_empty() {
                ("github-runs", None)
            } else {
                ("github-runs-repo", Some(json!({"repo": repo})))
            };
            let result = fixture
                .run_raw_loader(
                    "action-runs",
                    json!({"repo": repo, "assignee": assignee}),
                    None,
                    gh_json(label, &json!([])),
                )
                .await;
            assert_call(&result, label, slots);
            assert_eq!(result.valid().page, None);
        }
    }
    for (name, value) in [("assignee", json!("@me")), ("page_size", json!(20))] {
        let problem = fixture
            .run_resolved_panel(
                "action-runs",
                json!({name: value}),
                None,
                None,
                CliAnswer::denied(),
            )
            .await
            .unwrap_err();
        assert_eq!(problem.code, ProblemCode::InvalidParams);
        assert_eq!(problem.level, Some(ParamLevel::Panel));
        assert_eq!(problem.param, None);
        assert_eq!(
            problem.message,
            "params has a value the panel type doesn't declare"
        );
        assert_no_dispatch(&fixture);
    }
}

#[tokio::test]
async fn issues_map_to_typed_records_with_native_state_and_source_freshness() {
    let fixture = Fixture::new();
    let mut closed = issue(2);
    closed["state"] = json!("cLoSeD");
    closed["updatedAt"] = json!("2026-12-01T14:00:00+02:00");
    closed["labels"] = json!([{"name": "in progress"}]);
    closed["assignees"] = Value::Null;
    let result = fixture.first(ISSUES, json!([issue(1), closed])).await;
    assert_call(&result, ISSUES.label, Some(json!({"limit": 20})));
    assert_page(&result, ISSUES, None, false);
    assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
    assert_eq!(result.valid().as_of, format_rfc3339_ms(NOW - 1_000));
    assert!(result.envelope().get("as_of").is_none());
    assert_eq!(
        result.valid().records,
        [
            json!({
                "ref": {"backend":"github", "site":"github.com", "scope":"acme/widgets", "id":"1"},
                "title": "Issue 1", "state": "Open", "native_state": "OPEN",
                "url": "https://github.com/acme/widgets/issues/1",
                "assignees": ["octocat"], "labels": ["bug", "help wanted"],
                "updated_at": "2026-12-01T10:00:00Z"
            }),
            json!({
                "ref": {"backend":"github", "site":"github.com", "scope":"acme/widgets", "id":"2"},
                "title": "Issue 2", "state": "Closed", "native_state": "cLoSeD",
                "url": "https://github.com/acme/widgets/issues/2",
                "assignees": [], "labels": ["in progress"],
                "updated_at": "2026-12-01T14:00:00+02:00"
            }),
        ]
    );
}

fn check_run(status: &str, conclusion: &str) -> Value {
    json!({"__typename": "CheckRun", "name": "verify", "status": status, "conclusion": conclusion})
}

fn status_context(state: &str) -> Value {
    json!({"__typename": "StatusContext", "context": "ci/legacy", "state": state})
}

#[tokio::test]
async fn pull_requests_map_state_review_author_and_branches() {
    let fixture = Fixture::new();
    let mut response = vec![pull(1)];
    let cases = [
        (
            "oPeN",
            true,
            json!("changes_requested"),
            "Draft",
            "ChangesRequested",
        ),
        (
            "MeRgEd",
            true,
            json!("review_required"),
            "Merged",
            "ReviewRequired",
        ),
        ("cLoSeD", true, json!("constructor"), "Closed", "None"),
        ("OPEN", false, Value::Null, "Open", "None"),
        ("OPEN", false, json!(""), "Open", "None"),
        ("OPEN", false, json!("future"), "Open", "None"),
        ("OPEN", false, json!("approved"), "Open", "Approved"),
    ];
    for (index, (state, draft, review, _, _)) in cases.iter().enumerate() {
        let mut item = pull(index as u64 + 2);
        item["state"] = json!(state);
        item["isDraft"] = json!(draft);
        item["reviewDecision"] = review.clone();
        match index {
            0 => {
                item.as_object_mut().unwrap().remove("author");
            }
            1 => item["author"] = Value::Null,
            2 => item["author"] = json!({}),
            3 => item["author"] = json!({"login": null}),
            4 => {
                item.as_object_mut().unwrap().remove("reviewDecision");
            }
            _ => {}
        }
        response.push(item);
    }
    let settings = space_settings(json!({"jira.project": 2, "jira.site": false}));
    response[0]["title"] = json!("Pull 1 PROJ-7");
    let result = fixture
        .run_resolved_panel(
            PRS.panel,
            json!({}),
            Some(&settings),
            None,
            gh_json(PRS.label, &json!(response)),
        )
        .await
        .unwrap();
    assert_page(&result, PRS, None, false);
    assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
    assert_eq!(result.valid().as_of, format_rfc3339_ms(NOW - 1_000));
    let records = &result.valid().records;
    assert_eq!(
        records[0],
        json!({
            "ref": {"backend":"github", "site":"github.com", "scope":"acme/widgets", "id":"1"},
            "title": "Pull 1 PROJ-7", "state": "Open", "author": "octocat",
            "url": "https://github.com/acme/widgets/pull/1", "head": "feature/topic", "base": "main",
            "updated_at": "2026-12-01T11:00:00Z", "assignees": ["hubot", "octocat"],
            "checks": {"state": "None", "total": 0, "failed": 0}, "review": {"state": "Approved"}
        })
    );
    for (index, ((_, _, _, state, review), record)) in cases.iter().zip(&records[1..]).enumerate() {
        assert_eq!(record["state"], *state);
        assert_eq!(record["review"], json!({"state": review}));
        assert_eq!(record["author"], if index < 4 { "" } else { "octocat" });
        assert!(record.get("links").is_none());
    }
    assert_eq!(records.len(), cases.len() + 1);
    let valid_jira =
        space_settings(json!({"jira.project": "PROJ", "jira.site": "jira.example.test"}));
    let result = fixture
        .run_resolved_panel(
            PRS.panel,
            json!({}),
            Some(&valid_jira),
            None,
            gh_json(PRS.label, &json!([response[0]])),
        )
        .await
        .unwrap();
    assert!(result.valid().records[0].get("links").is_none());
}

#[tokio::test]
async fn pull_request_checks_classify_every_object_and_count_all_failures() {
    let fixture = Fixture::new();
    let cases = [
        (None, "None", 0, 0),
        (Some(Value::Null), "None", 0, 0),
        (Some(json!([])), "None", 0, 0),
        (Some(json!([null, null])), "None", 0, 0),
        (
            Some(json!([
                check_run("completed", "success"),
                check_run("COMPLETED", "NEUTRAL"),
                check_run("COMPLETED", "SKIPPED"),
                status_context("sUcCeSs"),
                null
            ])),
            "Passing",
            4,
            0,
        ),
        (
            Some(json!([
                check_run("IN_PROGRESS", "FAILURE"), check_run("COMPLETED", "STALE"),
                check_run("COMPLETED", ""), {}, status_context("unexpected"), status_context("SUCCESS"),
                {"status":"QUEUED","state":"ERROR"}, {"status":"COMPLETED","state":"SUCCESS"}
            ])),
            "Pending",
            8,
            0,
        ),
        (
            Some(json!([
                check_run("COMPLETED", "failure"), status_context("ERROR"),
                check_run("COMPLETED", "TIMED_OUT"), check_run("COMPLETED", "CANCELLED"),
                check_run("COMPLETED", "ACTION_REQUIRED"), check_run("COMPLETED", "STARTUP_FAILURE"),
                {"status":"","state":"ERROR"}, status_context("PENDING"), status_context("SUCCESS"), null
            ])),
            "Failing",
            9,
            7,
        ),
    ];
    let response: Vec<_> = cases
        .iter()
        .enumerate()
        .map(|(index, (rollup, ..))| {
            let mut item = pull(index as u64 + 1);
            if let Some(rollup) = rollup {
                item["statusCheckRollup"] = rollup.clone();
            } else {
                item.as_object_mut().unwrap().remove("statusCheckRollup");
            }
            item
        })
        .collect();
    let result = fixture.first(PRS, json!(response)).await;
    assert_eq!(result.valid().records.len(), cases.len());
    for ((_, state, total, failed), record) in cases.iter().zip(&result.valid().records) {
        assert_eq!(
            record["checks"],
            json!({"state": state, "total": total, "failed": failed})
        );
    }
}

#[tokio::test]
async fn both_lists_derive_canonical_refs_from_the_items_and_keep_original_urls() {
    let fixture = Fixture::new();
    for list in LISTS {
        let first = (list.item)(1);
        let original = (list.item)(2);
        for explicit in [false, true] {
            let host = if explicit {
                "GitHub.Enterprise.Example"
            } else {
                "GitHub.COM"
            };
            let url = |item: &Value| {
                item["url"]
                    .as_str()
                    .unwrap()
                    .replace("github.com", host)
                    .replace("acme/widgets", "Acme/WidGetS")
            };
            let mut mixed_case = first.clone();
            mixed_case["url"] = json!(url(&first));
            let mut same_identity_space = original.clone();
            same_identity_space["url"] = json!(url(&original).to_ascii_lowercase());
            let (params, label, slots) = if explicit {
                (
                    json!({"repo": "aCme/Widgets"}),
                    format!("{}-repo", list.label),
                    json!({"limit": 20, "repo": "aCme/Widgets"}),
                )
            } else {
                (json!({}), list.label.to_owned(), json!({"limit": 20}))
            };
            let result = fixture
                .run_resolved_panel(
                    list.panel,
                    params,
                    None,
                    None,
                    gh_json(&label, &json!([mixed_case, same_identity_space])),
                )
                .await
                .unwrap();
            assert_call(&result, &label, Some(slots));
            for (index, record) in result.valid().records.iter().enumerate() {
                assert_eq!(
                    record["ref"],
                    json!({
                        "backend":"github", "site":host.to_ascii_lowercase(),
                        "scope":"acme/widgets", "id":(index + 1).to_string()
                    })
                );
            }
            assert_eq!(result.valid().records.len(), 2);
            assert_eq!(result.valid().records[0]["url"], mixed_case["url"]);
            assert_eq!(result.valid().records[1]["url"], same_identity_space["url"]);
        }
    }
}

#[tokio::test]
async fn malformed_or_inconsistent_identity_refuses_the_whole_snapshot() {
    let fixture = Fixture::new();
    for list in LISTS {
        let item = (list.item)(2);
        let url = item["url"].as_str().unwrap();
        let (prefix, _) = url.rsplit_once('/').unwrap();
        let invalid_urls = [
            url.replace("https:", "http:"),
            url.replace("github.com", "alice@github.com"),
            url.replace("github.com", "github.com:443"),
            url.replace("github.com", "127.0.0.1"),
            url.replace("github.com", "[::1]"),
            url.replace("github.com", "github"),
            url.replace("github.com", "github.1test"),
            url.replace("github.com", "github..com"),
            url.replace("github.com", "-github.com"),
            url.replace("github.com", "github-.com"),
            url.replace("github.com", "github.com."),
            url.replace("github.com", &format!("{}.com", "x".repeat(64))),
            url.replace(
                "github.com",
                &format!("{}.com", vec!["x".repeat(63); 4].join(".")),
            ),
            url.replace("github.com", "gíthub.com"),
            url.replace("acme/widgets", "acme/%77idgets"),
            url.replace("acme/widgets", "acme/.."),
            url.replace("acme/widgets", "acme/wid gets"),
            url.replace("acme/widgets", "acme/widgets/extra"),
            url.replace("acme/widgets", "acme\\widgets"),
            url.replace(
                if list.panel == ISSUES.panel {
                    "/issues/"
                } else {
                    "/pull/"
                },
                "/other/",
            ),
            format!("{url}?secret=1"),
            format!("{url}#secret"),
            format!("{url}\n"),
            format!(" {url}"),
            format!("{prefix}/02"),
            format!("{prefix}/3"),
        ];
        for bad_url in invalid_urls {
            let mut bad = item.clone();
            bad["url"] = json!(bad_url);
            let result = fixture.first(list, json!([(list.item)(1), bad])).await;
            let message = assert_list_error(&result, list, list.label, "source_failed");
            assert!(!message.contains(&bad_url), "{bad_url:?}");
        }
        for number in [
            Value::Null,
            json!(0),
            json!(-1),
            json!(2.5),
            json!("2"),
            json!(9_007_199_254_740_992_u64),
        ] {
            let mut bad = item.clone();
            bad["number"] = number;
            if let Some(number) = bad["number"].as_u64() {
                bad["url"] = json!(format!("{prefix}/{number}"));
            }
            let result = fixture.first(list, json!([bad])).await;
            assert_list_error(&result, list, list.label, "source_failed");
        }
        for other_url in [
            url.replace("github.com", "github.example.test"),
            url.replace("widgets", "other"),
        ] {
            let mut mixed = item.clone();
            mixed["url"] = json!(other_url);
            let result = fixture.first(list, json!([(list.item)(1), mixed])).await;
            assert_list_error(&result, list, list.label, "source_failed");
        }
        let label = format!("{}-repo", list.label);
        let result = fixture
            .run_resolved_panel(
                list.panel,
                json!({"repo":"acme/other"}),
                None,
                None,
                gh_json(&label, &json!([item])),
            )
            .await
            .unwrap();
        assert_list_error(&result, list, &label, "source_failed");
        let duplicate = fixture.first(list, json!([item, item])).await;
        assert_failure(&duplicate, RunErrorCode::InvalidOutput);
    }
}

#[tokio::test]
async fn malformed_provider_fields_refuse_the_whole_snapshot() {
    let fixture = Fixture::new();
    for list in LISTS {
        for (name, invalid) in [
            (
                "state",
                vec![Value::Null, json!(5), json!("InProgress"), json!("")],
            ),
            (
                "title",
                vec![Value::Null, json!({"secret": "do not stringify"})],
            ),
            ("updatedAt", vec![Value::Null, json!(5), json!("")]),
            (
                "assignees",
                vec![json!({}), json!([5]), json!([{"login":false}])],
            ),
        ] {
            for value in invalid {
                let mut item = (list.item)(2);
                item[name] = value;
                let result = fixture.first(list, json!([(list.item)(1), item])).await;
                let message = assert_list_error(&result, list, list.label, "source_failed");
                assert!(!message.contains("do not stringify"));
            }
            let mut absent = (list.item)(2);
            absent.as_object_mut().unwrap().remove(name);
            let result = fixture.first(list, json!([absent])).await;
            if name == "assignees" {
                assert_eq!(result.valid().records[0]["assignees"], json!([]));
            } else {
                assert_list_error(&result, list, list.label, "source_failed");
            }
        }
        for bad in [Value::Null, json!(5), json!([])] {
            let result = fixture.first(list, json!([bad])).await;
            assert_list_error(&result, list, list.label, "source_failed");
        }
        let mut bad_date = (list.item)(1);
        bad_date["updatedAt"] = json!("not a timestamp");
        let result = fixture.first(list, json!([bad_date])).await;
        assert_failure(&result, RunErrorCode::InvalidOutput);
    }
    for (list, name, invalid) in [
        (
            ISSUES,
            "labels",
            vec![json!({}), json!([[]]), json!([{"name": 2}])],
        ),
        (PRS, "isDraft", vec![Value::Null, json!("false")]),
        (
            PRS,
            "headRefName",
            vec![Value::Null, json!(""), json!(true)],
        ),
        (PRS, "baseRefName", vec![Value::Null, json!(""), json!({})]),
        (
            PRS,
            "author",
            vec![json!("octocat"), json!([]), json!({"login": 1})],
        ),
        (PRS, "reviewDecision", vec![json!(1), json!({})]),
        (
            PRS,
            "statusCheckRollup",
            vec![
                json!({}),
                json!([true]),
                json!([[]]),
                json!([{"status": 1}]),
                json!([{"status": "QUEUED", "state": false}]),
                json!([{"status": "QUEUED", "conclusion": 5}]),
                json!([check_run("COMPLETED", "FAILURE"), {"state": 5}]),
            ],
        ),
    ] {
        for value in invalid {
            let mut item = (list.item)(2);
            item[name] = value;
            let result = fixture.first(list, json!([(list.item)(1), item])).await;
            assert_list_error(&result, list, list.label, "source_failed");
        }
    }
    for name in ["isDraft", "headRefName", "baseRefName"] {
        let mut item = pull(1);
        item.as_object_mut().unwrap().remove(name);
        let result = fixture.first(PRS, json!([item])).await;
        assert_list_error(&result, PRS, PRS.label, "source_failed");
    }
    let mut pr = pull(1);
    pr["headRefName"] = json!("x".repeat(4097));
    let result = fixture.first(PRS, json!([pr])).await;
    assert_failure(&result, RunErrorCode::InvalidOutput);
}

fn encoded_content_bytes(text: &str) -> usize {
    text.chars()
        .map(|c| match c {
            '\u{0}'..='\u{1f}' => 6,
            '"' | '\\' => 2,
            _ => c.len_utf8(),
        })
        .sum()
}

fn assert_cut(raw: &str, cut: &str, max: usize) {
    assert!(serde_json::to_string(cut).unwrap().len() - 2 <= max);
    assert!(encoded_content_bytes(cut) <= max);
    let prefix = cut
        .strip_suffix('…')
        .expect("the cut ends with an ellipsis");
    let omitted = raw
        .strip_prefix(prefix)
        .expect("the cut retains a whole-scalar prefix");
    let next = omitted.chars().next().unwrap();
    assert!(encoded_content_bytes(&format!("{prefix}{next}…")) > max);
}

#[tokio::test]
async fn list_display_cuts_preserve_whole_unicode_scalars_and_validate_past_the_cap() {
    let fixture = Fixture::new();
    let long = "🧪é\"\\\u{0001}\n".repeat(300);
    for (list, column, name) in [
        (ISSUES, "labels", "name"),
        (ISSUES, "assignees", "login"),
        (PRS, "assignees", "login"),
    ] {
        let mut source = (list.item)(1);
        source["title"] = json!(long);
        if list.panel == PRS.panel {
            source["author"]["login"] = json!(long);
        }
        let mut tags = vec![
            json!(null),
            json!({}),
            json!({name: null}),
            json!({name: ""}),
            json!({name: long}),
        ];
        tags.extend((1..20).map(|i| json!({name: format!("tag-{i}")})));
        source[column] = json!(tags);
        let result = fixture.first(list, json!([source])).await;
        let record = &result.valid().records[0];
        assert_cut(&long, record["title"].as_str().unwrap(), 512);
        if list.panel == PRS.panel {
            assert_cut(&long, record["author"].as_str().unwrap(), 1024);
        }
        let display = record[column].as_array().unwrap();
        assert_eq!(display.len(), 16);
        assert_cut(&long, display[0].as_str().unwrap(), 64);
        assert_eq!(
            display[1..],
            (1..16)
                .map(|i| json!(format!("tag-{i}")))
                .collect::<Vec<_>>()
        );
        tags.push(json!({name: {"not":"a string"}}));
        source[column] = json!(tags);
        let invalid = fixture.first(list, json!([source])).await;
        assert_list_error(&invalid, list, list.label, "source_failed");
    }
    let mut source = issue(1);
    source.as_object_mut().unwrap().remove("labels");
    let result = fixture.first(ISSUES, json!([source])).await;
    assert_eq!(result.valid().records[0]["labels"], json!([]));
    source["labels"] = Value::Null;
    let result = fixture.first(ISSUES, json!([source])).await;
    assert_eq!(result.valid().records[0]["labels"], json!([]));
}

fn jira_link(site: &str, key: &str) -> Value {
    json!({
        "rel": "relates", "type": "issue",
        "ref": {"backend":"jira", "site":site, "scope":"PROJ", "id":key},
        "label": key
    })
}

#[tokio::test]
async fn issue_links_only_use_valid_jira_bindings_and_the_issue_title() {
    let fixture = Fixture::new();
    let mut issue = issue(1);
    issue["title"] = json!("Fix proj-12, PROJ-12, OTHER-1, then PROJ-7");
    issue["body"] = json!("PROJ-126");
    let mut only_body = issue.clone();
    only_body["number"] = json!(2);
    only_body["url"] = json!("https://github.com/acme/widgets/issues/2");
    only_body["title"] = json!("OTHER-1 only");
    let cases = [
        (json!({}), false),
        (json!({"jira.project":"PROJ"}), false),
        (json!({"jira.site":"jira.example.test"}), false),
        (
            json!({"jira.project":"pRoJ", "jira.site":"jira.example.test"}),
            false,
        ),
        (
            json!({"jira.project":"PROJ\n", "jira.site":"jira.example.test"}),
            false,
        ),
        (
            json!({"jira.project":"PROJ", "jira.site":"https://jira.example.test"}),
            false,
        ),
        (
            json!({"jira.project":"PROJ", "jira.site":"jira.example.test."}),
            false,
        ),
        (
            json!({"jira.project":"PROJ", "jira.site":"jira.example.test:443"}),
            false,
        ),
        (
            json!({"jira.project":"PROJ", "jira.site":"jira.example.test/path"}),
            false,
        ),
        (
            json!({"jira.project":"PROJ", "jira.site":"user@jira.example.test"}),
            false,
        ),
        (
            json!({"jira.project":"PROJ", "jira.site":" Jira.Example.Test"}),
            false,
        ),
        (
            json!({"jira.project":"PROJ", "jira.site":"Jira.Example.Test"}),
            true,
        ),
    ];
    for (values, links) in cases {
        let result = fixture
            .run_resolved_panel(
                ISSUES.panel,
                json!({}),
                Some(&space_settings(values)),
                None,
                gh_json(ISSUES.label, &json!([issue, only_body])),
            )
            .await
            .unwrap();
        let valid = result.valid();
        assert_eq!(valid.outcome(), ResultOutcome::Complete);
        if links {
            assert_eq!(
                valid.records[0]["links"],
                json!([
                    jira_link("jira.example.test", "PROJ-12"),
                    jira_link("jira.example.test", "PROJ-7")
                ])
            );
        } else {
            assert!(valid.records[0].get("links").is_none());
        }
        assert!(valid.records[1].get("links").is_none());
    }
    for (key, parameter) in [("jira.project", "jira_project"), ("jira.site", "jira_site")] {
        let result = fixture
            .run_resolved_panel(
                ISSUES.panel,
                json!({}),
                Some(&space_settings(json!({key: true}))),
                None,
                CliAnswer::denied(),
            )
            .await
            .unwrap_err();
        assert_eq!(result.code, ProblemCode::InvalidParams);
        assert_eq!(result.param.as_deref(), Some(parameter));
        assert_eq!(result.level, Some(ParamLevel::Setting));
        assert_eq!(result.setting.as_deref(), Some(key));
        assert_no_dispatch(&fixture);
    }
    let problem = fixture
        .run_resolved_panel(
            ISSUES.panel,
            json!({}),
            Some("{"),
            None,
            CliAnswer::denied(),
        )
        .await
        .unwrap_err();
    assert_eq!(problem.code, ProblemCode::SettingsUnusable);
    assert_no_dispatch(&fixture);
}

#[tokio::test]
async fn issue_links_use_the_original_title_and_keep_the_first_32_distinct_keys() {
    let fixture = Fixture::new();
    let settings = space_settings(json!({"jira.project":"PROJ", "jira.site":"jira.example.test"}));
    let mut item = issue(1);
    let suffix = (1..=33)
        .rev()
        .map(|n| format!("PROJ-{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    item["title"] = json!(format!(
        "{} proj-34 PROJ-34 OTHER-7 {suffix}",
        "x".repeat(520)
    ));
    let result = fixture
        .run_resolved_panel(
            ISSUES.panel,
            json!({}),
            Some(&settings),
            None,
            gh_json(ISSUES.label, &json!([item])),
        )
        .await
        .unwrap();
    assert_page(&result, ISSUES, None, false);
    let record = &result.valid().records[0];
    assert_eq!(record["title"], format!("{}…", "x".repeat(509)));
    let expected: Vec<_> = (3..=34)
        .rev()
        .map(|n| jira_link("jira.example.test", &format!("PROJ-{n}")))
        .collect();
    assert_eq!(record["links"], json!(expected));
    assert!(record.to_string().len() <= RECORD_MAX_BYTES);
}

#[tokio::test]
async fn aggregate_pr_overflow_is_refused_at_the_result_root() {
    let fixture = Fixture::new();
    let mut response = items(PRS, 200);
    let head = "h".repeat(2600);
    let base = "b".repeat(2600);
    for pr in response.as_array_mut().unwrap() {
        pr["headRefName"] = json!(head);
        pr["baseRefName"] = json!(base);
    }
    // The source is scripted; its size is below, but does not exercise, the stdout limiter.
    assert!(response.to_string().len() < 2_000_000);
    let result = fixture
        .run_resolved_panel(
            PRS.panel,
            json!({"page_size": 200}),
            None,
            None,
            gh_json(PRS.label, &response),
        )
        .await
        .unwrap();
    assert_call(&result, PRS.label, Some(json!({"limit": 200})));
    let LoaderOutput::Returned(text) = &result.run.output else {
        panic!("expected serialized loader output: {:?}", result.run.output);
    };
    assert!(text.len() > RESULT_MAX_BYTES);
    let failure = assert_failure(&result, RunErrorCode::InvalidOutput);
    assert_eq!(failure.index, None);
    assert_eq!(failure.pointer, None);
    assert_eq!(
        failure.summary,
        format!(
            "the result is {} bytes of JSON; the limit is 983040",
            text.len()
        )
    );

    let envelope = result.envelope();
    let records = envelope["records"].as_array().unwrap();
    assert_eq!(records.len(), 200);
    assert_eq!(
        envelope["page"],
        json!({"next_cursor": null, "truncated": true})
    );
    let (_, kinds) = fixture.resolve(PRS.panel).unwrap();
    let RunDescriptor::Registry(descriptor) =
        kind_descriptor("github", kinds.filled.as_deref().unwrap())
    else {
        panic!("the built-in PR kind uses a registry record");
    };
    for (index, record) in records.iter().enumerate() {
        assert!(record.to_string().len() < RECORD_MAX_BYTES);
        assert_eq!(record["ref"]["id"], (index + 1).to_string());
        assert_eq!(record["head"], head);
        assert_eq!(record["base"], base);
    }
    for chunk in records.chunks(100) {
        let bounded = json!({"type": PRS.record, "records":chunk, "page":envelope["page"]});
        check_result(
            RecordTypeRegistry::shipped().unwrap(),
            &descriptor,
            &bounded.to_string(),
            NOW,
        )
        .expect("all the mapped records are valid independently of the aggregate cap");
    }
}

#[tokio::test]
async fn both_list_loaders_cut_source_error_messages_before_summary() {
    let fixture = Fixture::new();
    let detail = "🧪é\"\\\u{0001}\n".repeat(300);
    for list in LISTS {
        let result = fixture
            .run_resolved_panel(
                list.panel,
                json!({}),
                None,
                None,
                CliAnswer::refused(list.label, CliErrorCode::SourceTimeout, detail.clone()),
            )
            .await
            .unwrap();
        let message = assert_list_error(&result, list, list.label, "source_timeout");
        assert!(message.starts_with("gh didn't answer in time ("));
        assert_cut(
            &format!("gh didn't answer in time ({detail})"),
            &message,
            1024,
        );
    }
}

#[tokio::test]
async fn source_errors_keep_their_codes_and_unapproved_entries_fail_the_run() {
    let fixture = Fixture::new();
    for (panel, label, _) in CLI_BASES {
        let list = LISTS.iter().find(|list| list.panel == panel).copied();
        let cases = [
            (
                CliErrorCode::SourceFailed,
                "the command exited with status 4",
                "auth_required",
                "gh auth login",
            ),
            (
                CliErrorCode::SourceFailed,
                "the command exited with status 1",
                "source_failed",
                "gh auth status",
            ),
            (
                CliErrorCode::SourceFailed,
                "the command exited with status 42",
                "source_failed",
                "gh auth status",
            ),
            (
                CliErrorCode::SourceFailed,
                "the command couldn't be started",
                "source_failed",
                "where gh is installed",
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
                "an argument didn't match",
                "source_failed",
                "isn't owner/name",
            ),
        ];
        for (error, detail, code, phrase) in cases {
            // The preexisting Action runs loader is outside this release's list error changes.
            if list.is_none() && detail.ends_with("42") {
                continue;
            }
            let result = fixture
                .run_resolved_panel(
                    panel,
                    json!({}),
                    None,
                    None,
                    CliAnswer::refused(label, error, detail.to_owned()),
                )
                .await
                .unwrap();
            let message = if let Some(list) = list {
                assert_call(&result, label, Some(json!({"limit": 20})));
                assert_list_error(&result, list, label, code)
            } else {
                assert_call(&result, label, None);
                let valid = result.valid();
                assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors);
                assert!(valid.records.is_empty() && valid.page.is_none());
                let [error] = valid.errors.as_slice() else {
                    panic!("{:?}", valid.errors);
                };
                assert_eq!(error["source"], label);
                assert_eq!(error["code"], code);
                error["message"].as_str().unwrap().to_owned()
            };
            assert!(
                message.contains(phrase) && message.contains(detail),
                "{message}"
            );
            if list.is_some() && error == CliErrorCode::BadArgs {
                assert!(message.contains("limit isn't an integer from 1 to 200"));
            }
        }
        let denied = fixture
            .run_resolved_panel(panel, json!({}), None, None, CliAnswer::denied())
            .await
            .unwrap();
        assert_failure(&denied, RunErrorCode::NotApproved);
        assert!(matches!(denied.run.output, LoaderOutput::Failed(_)));
    }
    for list in LISTS {
        for source in [json!({"not":"a list"}), items(list, 21)] {
            let result = fixture.first(list, source).await;
            assert_list_error(&result, list, list.label, "source_failed");
        }
    }
    let runs = fixture
        .run_resolved_panel(
            "action-runs",
            json!({}),
            None,
            None,
            gh_json("github-runs", &json!({"not":"a list"})),
        )
        .await
        .unwrap();
    assert_eq!(runs.valid().outcome(), ResultOutcome::EmptyWithErrors);
    assert_eq!(runs.valid().page, None);
    assert_eq!(
        runs.valid().errors,
        [json!({
            "source": "github-runs", "code": "source_failed", "message": "gh's output isn't a list"
        })]
    );
}

// Frozen definition hashes from the published 1.0.0 and 1.1.0 allowlists, not derived
// from the 2.0.0 block under test. An absent 1.0.0 hash marks an entry added in 1.1.0.
const HISTORICAL_ENTRIES: [(&str, Option<&str>, &str); 14] = [
    (
        "github-issues",
        Some("1f979f869a50b047fb1ab97fc16f28a2e88a6b71fe03eced17f1e8c04e990117"),
        "1f979f869a50b047fb1ab97fc16f28a2e88a6b71fe03eced17f1e8c04e990117",
    ),
    (
        "github-issues-repo",
        Some("3d2f78114d11d5f20664318f9a24bf7996ec16c839577c70802f9637f6df89ee"),
        "3d2f78114d11d5f20664318f9a24bf7996ec16c839577c70802f9637f6df89ee",
    ),
    (
        "github-issues-assigned",
        None,
        "7e51f15fb0f769ab36491e6c27cbb75fbd3866605493d484991a454faf842e63",
    ),
    (
        "github-issues-assigned-repo",
        None,
        "7b3e4b782e65f92202f77add38765bb93c96cfec5af5f623905764991d76b329",
    ),
    (
        "github-issues-unassigned",
        None,
        "3b74e35667b41c2b8f515cb41d896d798b1691e071b1e5a1b52e5ae2288d5e8d",
    ),
    (
        "github-issues-unassigned-repo",
        None,
        "81ef17db309a4a93c85a00d4247a53816d9f2a3edc2f053ce0e411140d099687",
    ),
    (
        "github-prs",
        Some("69bb7aa120b51b4dee9ee343b64a8494cedf6d9259ede58464b43bc870b073e8"),
        "d0ca208084c80233483855dd7e65c8cb4abaf986c1545c70cb8a5ca4c9c23938",
    ),
    (
        "github-prs-repo",
        Some("fb5402ec4cdc5e40410c65adc005c4e80ef4dade24b98cdd0a5f1a6d9038125a"),
        "5f34d34faf2691cfe0ecf43eefb13916b6605a6366335ecf74d6f7271b6e0851",
    ),
    (
        "github-prs-assigned",
        None,
        "bb1357d58520b5a6b0d93b68ddcfe790d8dfbbcfd7c96c8f8d19c117e5870d1b",
    ),
    (
        "github-prs-assigned-repo",
        None,
        "869aee7e57fef3acb18251286c37c572edede70ae3d2bc89026a8f0253c871f0",
    ),
    (
        "github-prs-unassigned",
        None,
        "fe8a15b69106885779cca715ed7510dd1b08caf5fe07b19401fa20d45b2b1f8d",
    ),
    (
        "github-prs-unassigned-repo",
        None,
        "f200ac88c2b3553021d3e46718cf8001bdd812ee060cc1dc6ea42fea5727e9fd",
    ),
    (
        "github-runs",
        Some("bc5b9a5296b9f5867b5e8e748c0c177bf98568f6d9d983a3ebabd0c0f7fab732"),
        "bc5b9a5296b9f5867b5e8e748c0c177bf98568f6d9d983a3ebabd0c0f7fab732",
    ),
    (
        "github-runs-repo",
        Some("cfdd0257b200dbf8e24ae776f26b97c873aac23cc5204d7829c2023363f0ce4d"),
        "cfdd0257b200dbf8e24ae776f26b97c873aac23cc5204d7829c2023363f0ce4d",
    ),
];

#[test]
fn cli_approvals_keep_replace_or_add_by_label_on_both_upgrades() {
    let text = allowlist(G1_README);
    let fresh = parse_host_settings(text).unwrap();
    assert_eq!(fresh.entries().len(), 14);
    for entry in fresh.entries() {
        assert_eq!(fresh.state(entry), EntryState::Pending);
    }

    let (_, upgrade) = G1_README.split_once("## Upgrading to 2.0.0").unwrap();
    let (matrix, history) = upgrade.split_once("### Historical: 1.0.0 → 1.1.0").unwrap();
    let actions: BTreeMap<_, _> = matrix
        .lines()
        .filter(|line| line.starts_with("| `github-"))
        .flat_map(|row| {
            let columns: Vec<_> = row.trim_matches('|').split('|').map(str::trim).collect();
            columns[0]
                .split(", ")
                .map(move |label| (label.trim_matches('`'), (columns[1], columns[2])))
        })
        .collect();
    assert_eq!(actions.len(), 14);
    let old_10: BTreeMap<_, _> = HISTORICAL_ENTRIES
        .iter()
        .filter_map(|&(label, v10, _)| v10.map(|hash| (label, hash)))
        .collect();
    let old_11: BTreeMap<_, _> = HISTORICAL_ENTRIES
        .iter()
        .map(|&(label, _, v11)| (label, v11))
        .collect();
    assert_eq!(old_10.len(), 6);
    assert_eq!(old_11.len(), 14);
    // The 1.0 → 1.1 account predates the paged entries: four kept, two changed,
    // and the eight filtered forms added.
    let history = history.split_once("\n## ").unwrap().0;
    let (kept, replaced) = history.split_once("; it replaced ").unwrap();
    let (replaced, added) = replaced
        .split_once(" to request assignees and added ")
        .unwrap();
    for (&label, &v10) in &old_10 {
        let account = if old_11[label] == v10 { kept } else { replaced };
        assert!(account.contains(&format!("`{label}`")), "{label}");
    }
    assert_eq!(kept.matches("`github-").count(), 4);
    assert_eq!(replaced.matches("`github-").count(), 2);
    assert!(added.contains("eight filtered `-assigned` and `-unassigned` forms"));

    for (from_1_0, approvals) in [(true, old_10), (false, old_11)] {
        // Host settings after merging by label: the 2.0.0 definitions and the old approvals.
        let mut merged: Value = serde_json::from_str(text).unwrap();
        merged["approvals"] = json!(approvals);
        let settings = parse_host_settings(&merged.to_string()).unwrap();
        let mut counts = [0; 3];
        for entry in settings.entries() {
            let label = entry.label.as_str();
            let (v10, v11) = actions[label];
            let action = if from_1_0 { v10 } else { v11 };
            let old = approvals.get(label).copied();
            let expected = match action {
                "Keep" => {
                    assert!(label.starts_with("github-runs"));
                    assert_eq!(old, Some(entry.definition_hash.as_str()));
                    counts[0] += 1;
                    EntryState::Approved
                }
                "Replace" => {
                    assert!(!label.starts_with("github-runs"));
                    assert_ne!(old.unwrap(), entry.definition_hash);
                    counts[1] += 1;
                    EntryState::Changed
                }
                "Add" => {
                    assert!(from_1_0 && old.is_none());
                    assert!(label.contains("-assigned") || label.contains("-unassigned"));
                    counts[2] += 1;
                    EntryState::Pending
                }
                other => panic!("{label}: unknown upgrade action {other}"),
            };
            assert_eq!(settings.state(entry), expected, "{label}");
            merged["approvals"][label] = json!(entry.definition_hash);
        }
        assert_eq!(counts, if from_1_0 { [2, 4, 8] } else { [2, 12, 0] });
        let approved = parse_host_settings(&merged.to_string()).unwrap();
        for entry in approved.entries() {
            assert_eq!(approved.state(entry), EntryState::Approved);
        }

        let entries = merged["cli"].as_array_mut().unwrap();
        entries.push(entries[0].clone());
        assert_eq!(
            parse_host_settings(&merged.to_string()).unwrap_err().detail,
            "cli[14].label repeats the label of cli[0]"
        );
    }
}

// Reviewers' comments (#488). Names and texts are invented.

const PR_URL: &str = "https://github.com/acme/space-repo/pull/42";
const NEEDS_REVIEW_SOURCE: &str = "Reviewers' comments need the new source github-pr-review: run combine plugin setup github on this host, or approve it in Plugins";
const RETRY_PATCH: &str = "diff --git a/src/retry.rs b/src/retry.rs
index abcd123..abcd124 100644
--- a/src/retry.rs
+++ b/src/retry.rs
@@ -38,5 +38,6 @@ fn wait
 fn next(base: u32) -> u32 {
-    let wait = base * 2;
+    let cap = 60;
+    let wait = base.saturating_mul(2);
     // jitter
     wait
 }
";
const MOVED_PATCH: &str = "diff --git a/src/was.rs b/src/now.rs
similarity index 100%
rename from src/was.rs
rename to src/now.rs
";

fn fixture_answer(text: &str) -> CliAnswer {
    gh_json(REVIEW_SOURCE, &serde_json::from_str(text).unwrap())
}

fn shipped_threads() -> CliAnswer {
    fixture_answer(include_str!("fixtures/github-reviews/threads.json"))
}

/// An open thread on line 1 of `path`, with `comments` comments of `body`.
fn thread(id: u64, path: &str, comments: u64, body: &str) -> Value {
    let comment = |n: u64| {
        json!({
            "id": format!("C_{id}_{n}"), "url": format!("{PR_URL}#discussion_r{id}{n}"),
            "body": body, "createdAt": format_rfc3339_ms(NOW + 1_000 * (100 * id + n)),
            "state": "SUBMITTED", "isMinimized": false, "author": {"login": "ada"},
        })
    };
    let mut first = comment(0);
    first["diffHunk"] = json!("@@ -0,0 +1 @@\n+new");
    json!({
        "id": format!("T_{id}"), "isResolved": false, "isOutdated": false, "subjectType": "LINE",
        "path": path, "line": 1, "startLine": null, "originalLine": 1, "originalStartLine": null,
        "diffSide": "RIGHT", "startDiffSide": null,
        "first": {"totalCount": comments, "nodes": [first]},
        "latest": {"nodes": (comments.saturating_sub(9)..comments).map(comment).collect::<Vec<_>>()},
    })
}

fn threads_answer(total: u64, nodes: Vec<Value>) -> CliAnswer {
    let threads = json!({"totalCount": total, "nodes": nodes});
    review_answer(PR_URL, threads, json!({"totalCount": 0, "nodes": []}))
}

fn refused_review(code: CliErrorCode, message: &str) -> CliAnswer {
    CliAnswer::refused(REVIEW_SOURCE, code, message.to_owned())
}

fn too_large() -> CliAnswer {
    refused_review(
        CliErrorCode::SourceFailed,
        "github-pr-review: the command wrote more than 2000000 bytes; its output was refused",
    )
}

impl Fixture {
    async fn reviewed(
        &self,
        fill: PrFill,
        cursor: Option<&str>,
        answer: CliAnswer,
        reviews: impl IntoIterator<Item = CliAnswer>,
    ) -> (Executed, Option<LoaderViewVerdict>) {
        self.sources.reviews.lock().unwrap().extend(reviews);
        self.sources.review_calls.lock().unwrap().clear();
        let order = self.pr_order(&SpaceId(SPACE.into()), fill);
        let result = self.pr_reply(&order, cursor, Some(answer)).await;
        self.sources.reviews.lock().unwrap().clear();
        result
    }

    async fn reviewed_diff(
        &self,
        patch: &str,
        reviews: impl IntoIterator<Item = CliAnswer>,
    ) -> (Executed, Option<LoaderViewVerdict>) {
        self.reviewed(DIFF, None, diff_answer(patch), reviews).await
    }

    fn review_calls(&self) -> Vec<Value> {
        self.sources.review_calls.lock().unwrap().clone()
    }
}

/// The records of a drawn result with one error from the review source.
fn without_reviews<'a>(
    observation: &'a (Executed, Option<LoaderViewVerdict>),
    code: &str,
    message: &str,
) -> &'a [Value] {
    let valid = observation.0.valid();
    assert_eq!(observation.1, Some(LoaderViewVerdict::Passed));
    assert_eq!(valid.outcome(), ResultOutcome::Partial);
    assert_eq!(
        valid.errors,
        [json!({"source": REVIEW_SOURCE, "code": code, "message": message})]
    );
    assert!(valid.records.iter().all(|r| r.get("threads").is_none()));
    &valid.records
}

fn thread_ids(record: &Value) -> Vec<&str> {
    record["threads"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| item["id"].as_str().unwrap())
        .collect()
}

fn item<'a>(record: &'a Value, id: &str) -> &'a Value {
    let items = record["threads"]["items"].as_array().unwrap();
    items.iter().find(|item| item["id"] == id).unwrap()
}

async fn shipped_diff() -> Vec<Value> {
    let fixture = Fixture::new();
    let patch = format!("{RETRY_PATCH}{MOVED_PATCH}");
    let result = fixture.reviewed_diff(&patch, [shipped_threads()]).await;
    assert_eq!(
        fixture.review_calls(),
        [
            json!({"owner": "owner=acme", "name": "name=space-repo", "number": "number=42",
            "threads": "threads=100", "reviews": "reviews=0"})
        ]
    );
    passed(&result).records.clone()
}

#[tokio::test]
async fn review_threads_are_on_their_file() {
    let records = shipped_diff().await;
    let retry = &records[0];
    assert_eq!(retry["path"], "src/retry.rs");
    assert_eq!(retry["patch"], RETRY_PATCH);
    // Oldest first, not in the order of the answer.
    assert_eq!(
        thread_ids(retry),
        [
            "T_line",
            "T_range",
            "T_crossed",
            "T_old",
            "T_outdated",
            "T_file"
        ]
    );
    assert_eq!(retry["threads"]["total"], 6);
    assert_eq!(retry["threads"]["all"], json!({"total": 8, "loaded": 8}));
    let comment = |author, at, n, body| {
        json!({"author": author, "created_at": at, "url": format!("{PR_URL}#discussion_r{n}"),
            "body_markdown": body, "cut": false, "hidden": false})
    };
    assert_eq!(
        *item(retry, "T_line"),
        json!({
            "id": "T_line", "url": format!("{PR_URL}#discussion_r2"), "side": "new",
            "start": 40, "end": 40,
            "was": {"start": 40, "end": 40, "lines": [
                {"text": "    let wait = base.saturating_mul(2);", "changed": true, "cut": false}
            ], "before": [
                {"text": "fn next(base: u32) -> u32 {", "changed": false, "cut": false},
                {"text": "    let cap = 60;", "changed": true, "cut": false}
            ]},
            "resolved": false, "outdated": false, "comments_total": 2,
            "comments": [
                comment("ada", "2026-12-01T10:00:00Z", 2, "This still overflows. Clamp it to the `cap`?"),
                comment("bo", "2026-12-03T10:00:00Z", 3, "Agreed, and a test please."),
            ],
        })
    );
    let old = item(retry, "T_old");
    assert_eq!(old["side"], "old");
    assert_eq!(old["resolved"], true);
    assert_eq!(
        old["was"],
        json!({"start": 39, "end": 39, "lines": [
            {"text": "    let wait = base * 2;", "changed": true, "cut": false}
        ], "before": [
            {"text": "fn next(base: u32) -> u32 {", "changed": false, "cut": false}
        ]})
    );
}

#[tokio::test]
async fn a_range_keeps_its_end() {
    let records = shipped_diff().await;
    let lines = json!([
        {"text": "    let cap = 60;", "changed": true, "cut": false},
        {"text": "    let wait = base.saturating_mul(2);", "changed": true, "cut": false},
        {"text": "    // jitter", "changed": false, "cut": false},
    ]);
    // The lines above on that side, as far as the hunk goes: at most three.
    let was = json!({"start": 39, "end": 41, "lines": lines, "before": [
        {"text": "fn next(base: u32) -> u32 {", "changed": false, "cut": false}
    ]});
    let range = item(&records[0], "T_range");
    assert_eq!((&range["start"], &range["end"]), (&json!(39), &json!(41)));
    assert_eq!(range["was"], was);
    // From the old side to the new one: only the end is a line of the thread's side.
    let crossed = item(&records[0], "T_crossed");
    assert!(crossed.get("start").is_none());
    assert_eq!(crossed["end"], 41);
    assert_eq!(crossed["was"], was);

    // A long range keeps its last 20 lines, and the numbers are those of the lines kept.
    let fixture = Fixture::new();
    let mut long = thread(1, "file", 1, "All of this?");
    let hunk: String = (1..=30).map(|n| format!("\n+line {n}")).collect();
    long["first"]["nodes"][0]["diffHunk"] = json!(format!("@@ -0,0 +1,30 @@{hunk}"));
    for (name, line) in [("startLine", 3), ("originalStartLine", 3)] {
        long[name] = json!(line);
    }
    for name in ["line", "originalLine"] {
        long[name] = json!(30);
    }
    long["startDiffSide"] = json!("RIGHT");
    let mut wide = long.clone();
    wide["id"] = json!("T_2");
    let hunk: String = (1..=30)
        .map(|_| format!("\n+{}", "é".repeat(300)))
        .collect();
    wide["first"]["nodes"][0]["diffHunk"] = json!(format!("@@ -0,0 +1,30 @@{hunk}"));
    let answer = threads_answer(2, vec![long, wide]);
    let result = fixture
        .reviewed_diff(&added_diff("file", "new"), [answer])
        .await;
    let record = &passed(&result).records[0];
    let was = &item(record, "T_1")["was"];
    assert_eq!((&was["start"], &was["end"]), (&json!(11), &json!(30)));
    assert_eq!(was["lines"].as_array().unwrap().len(), 20);
    assert_eq!(was["lines"][0]["text"], "line 11");
    assert_eq!(was["lines"][19]["text"], "line 30");
    let above: Vec<&str> = was["before"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["text"].as_str().unwrap())
        .collect();
    assert_eq!(above, ["line 8", "line 9", "line 10"]);
    let was = &item(record, "T_2")["was"];
    assert_eq!((&was["start"], &was["end"]), (&json!(26), &json!(30)));
    assert_eq!(
        was["lines"][0],
        json!({"text": "é".repeat(200), "changed": true, "cut": true})
    );
}

#[tokio::test]
async fn an_outdated_thread_keeps_its_quote() {
    let records = shipped_diff().await;
    let outdated = item(&records[0], "T_outdated");
    assert_eq!(outdated["outdated"], true);
    assert!(outdated.get("start").is_none() && outdated.get("end").is_none());
    assert_eq!(
        outdated["was"],
        json!({"start": 10, "end": 11, "lines": [
            {"text": "use b;", "changed": true, "cut": false},
            {"text": "use c;", "changed": true, "cut": false},
        ], "before": [
            {"text": "use std;", "changed": false, "cut": false},
            {"text": "use a;", "changed": true, "cut": false},
        ]})
    );
}

#[tokio::test]
async fn a_file_thread_has_no_lines() {
    let records = shipped_diff().await;
    let file = item(&records[0], "T_file");
    for name in ["start", "end", "was"] {
        assert!(file.get(name).is_none(), "{name}");
    }
    assert_eq!(file["side"], "new");
    assert_eq!(file["comments"][0]["body_markdown"], "Split this file?");
}

#[tokio::test]
async fn threads_of_absent_files_come_last() {
    let records = shipped_diff().await;
    assert_eq!(records.len(), 3);
    // The thread on the old name is on the renamed file.
    assert_eq!(records[1]["path"], "src/now.rs");
    assert_eq!(thread_ids(&records[1]), ["T_moved"]);
    assert!(records[1]["threads"].get("all").is_none());
    let mut gone = records[2].clone();
    let threads = gone.as_object_mut().unwrap().remove("threads").unwrap();
    assert_eq!(
        gone,
        json!({"path": "docs/gone.md", "status": "Modified", "binary": false, "additions": 0,
            "deletions": 0, "patch": "", "truncated": false})
    );
    assert_eq!(threads["total"], 1);
    assert_eq!(threads["items"][0]["id"], "T_gone");
}

/// Files of which five make a page a little too large.
fn five_files() -> Vec<String> {
    (0..5)
        .map(|n| added_diff(&format!("f-{n}"), &"x".repeat(196_300)))
        .collect()
}

#[tokio::test]
async fn later_pages_carry_their_threads() {
    let fixture = Fixture::new();
    let patch = five_files().concat() + &added_diff("last", "new");
    let nodes = || {
        [(1, "f-0"), (2, "f-1"), (3, "f-4"), (4, "last"), (5, "gone")]
            .map(|(id, path)| thread(id, path, 1, &"é".repeat(1_900)))
            .to_vec()
    };
    let mut cursor: Option<String> = None;
    let mut seen = Vec::new();
    let mut pages = 0;
    loop {
        let answers = [threads_answer(5, nodes())];
        let result = fixture
            .reviewed(DIFF, cursor.as_deref(), diff_answer(&patch), answers)
            .await;
        let valid = passed(&result);
        pages += 1;
        assert!(result.0.envelope().to_string().len() <= RESULT_MAX_BYTES);
        for (at, record) in valid.records.iter().enumerate() {
            seen.push((
                record["path"].as_str().unwrap().to_owned(),
                thread_ids(record).join(","),
            ));
            let all = record["threads"].get("all").cloned();
            let expected = (at == 0).then(|| json!({"total": 5, "loaded": 5}));
            assert_eq!(all, expected);
        }
        let next = valid.page.as_ref().unwrap()["next_cursor"].clone();
        let Some(next) = next.as_str() else { break };
        cursor = Some(next.to_owned());
    }
    assert_eq!(pages, 2);
    let expected = [
        ("f-0", "T_1"),
        ("f-1", "T_2"),
        ("f-2", ""),
        ("f-3", ""),
        ("f-4", "T_3"),
        ("last", "T_4"),
        ("gone", "T_5"),
    ];
    assert_eq!(
        seen,
        expected.map(|(path, ids)| (path.to_owned(), ids.to_owned()))
    );
}

#[tokio::test]
async fn totals_count_what_was_left_out() {
    let fixture = Fixture::new();
    let mut nodes: Vec<_> = (0..100).map(|n| thread(n, "file", 1, "Why?")).collect();
    nodes[7] = thread(7, "file", 23, "Reply");
    let result = fixture
        .reviewed_diff(&added_diff("file", "new"), [threads_answer(214, nodes)])
        .await;
    let threads = &passed(&result).records[0]["threads"];
    assert_eq!(threads["all"], json!({"total": 214, "loaded": 100}));
    assert_eq!(threads["total"], 100);
    let long = item(&passed(&result).records[0], "T_7");
    assert_eq!(long["comments_total"], 23);
    let comments = long["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 10);
    assert_eq!(
        comments[0]["url"],
        format!("{PR_URL}#discussion_r70").as_str()
    );
    for (at, comment) in comments[1..].iter().enumerate() {
        assert_eq!(
            comment["url"],
            format!("{PR_URL}#discussion_r7{}", at + 14).as_str()
        );
    }
}

#[tokio::test]
async fn threads_never_shorten_a_patch() {
    let fixture = Fixture::new();
    let patch = added_diff("file", &"x".repeat(196_300));
    let body = "é\"".repeat(2_000);
    let resolved = |id| {
        let mut thread = thread(id, "file", 5, &body);
        thread["isResolved"] = json!(true);
        thread
    };
    let run = async |nodes: Vec<Value>| {
        let answer = threads_answer(nodes.len() as u64, nodes);
        let result = fixture.reviewed_diff(&patch, [answer]).await;
        let record = passed(&result).records[0].clone();
        assert_eq!(record["patch"], patch.as_str());
        assert_eq!(record["truncated"], false);
        assert!(record["threads"].to_string().len() <= 60_000);
        assert!(record.to_string().len() <= 262_144);
        record
    };

    // Each body is cut at 4,000 bytes. Two threads of five comments fit, a third doesn't.
    let record = run(vec![thread(1, "file", 5, &body), resolved(2)]).await;
    assert_eq!(thread_ids(&record), ["T_1", "T_2"]);
    let comment = &item(&record, "T_1")["comments"][0];
    assert_eq!(comment["cut"], true);
    let kept = comment["body_markdown"].as_str().unwrap();
    assert!(body.starts_with(kept) && kept.len() + kept.matches('"').count() == 4_000);

    // First the oldest resolved threads lose their replies.
    let record = run(vec![
        resolved(1),
        thread(2, "file", 5, &body),
        resolved(3),
        thread(4, "file", 5, &body),
    ])
    .await;
    assert_eq!(thread_ids(&record), ["T_1", "T_2", "T_3", "T_4"]);
    let counts = |record: &Value, id: &str| {
        let thread = item(record, id);
        (
            thread["comments"].as_array().unwrap().len(),
            thread["comments_total"].as_u64().unwrap(),
        )
    };
    assert_eq!(counts(&record, "T_1"), (1, 5));
    assert_eq!(counts(&record, "T_3"), (1, 5));
    assert_eq!(counts(&record, "T_2"), (5, 5));

    // Then whole threads go: every resolved one before the oldest open one.
    let mut nodes: Vec<_> = (1..=4).map(|id| thread(id, "file", 5, &body)).collect();
    nodes.extend([resolved(5), resolved(6)]);
    let record = run(nodes).await;
    assert_eq!(thread_ids(&record), ["T_3", "T_4"]);
    assert_eq!(record["threads"]["total"], 6);
    assert_eq!(record["threads"]["all"], json!({"total": 6, "loaded": 6}));
}

#[tokio::test]
async fn extra_threads_never_break_a_page() {
    let fixture = Fixture::new();
    let absent = |body: &str| {
        let nodes = (0..100).map(|n| thread(n, &format!("gone-{n}"), 10, body));
        threads_answer(100, nodes.collect())
    };
    let paths = |records: &[Value], prefix: &str| {
        let path = |record: &Value| record["path"].as_str().unwrap().starts_with(prefix);
        records.iter().filter(|record| path(record)).count()
    };

    // 1,000 files leave no room for another record.
    let many: String = (0..1_000)
        .map(|n| added_diff(&format!("file-{n}"), "new"))
        .collect();
    let result = fixture.reviewed_diff(&many, [absent("Why?")]).await;
    let valid = passed(&result);
    assert_eq!(paths(&valid.records, "file-"), 1_000);
    assert_eq!(valid.records.len(), 1_000);
    assert_diff_offer(&result.0, None);
    assert_eq!(
        valid.records[0]["threads"],
        json!({"items": [], "total": 0, "all": {"total": 100, "loaded": 100}})
    );

    // A nearly full last page takes as many as fit, and still ends the diff.
    let four = five_files()[..4].concat();
    let result = fixture
        .reviewed_diff(&four, [absent(&"y".repeat(3_000))])
        .await;
    let valid = passed(&result);
    assert_eq!(paths(&valid.records, "f-"), 4);
    let extra = paths(&valid.records, "gone-");
    assert!((1..100).contains(&extra), "{extra}");
    assert!(result.0.envelope().to_string().len() <= RESULT_MAX_BYTES);
    assert_diff_offer(&result.0, None);

    // A full page: its own threads push its last file to the next one, and none is lost.
    let page: Vec<_> = five_files()[..4]
        .iter()
        .cloned()
        .chain([added_diff("f-4", &"x".repeat(194_000))])
        .collect();
    let answer = || {
        let nodes = (0..5).map(|n| thread(n, &format!("f-{n}"), 5, &"z".repeat(3_000)));
        threads_answer(5, nodes.collect())
    };
    let result = fixture.reviewed_diff(&page.concat(), [answer()]).await;
    assert_eq!(passed(&result).records.len(), 4);
    let cursor = diff_cursor(&page.concat(), 4);
    assert_diff_offer(&result.0, Some(&cursor));
    let result = fixture
        .reviewed(DIFF, Some(&cursor), diff_answer(&page.concat()), [answer()])
        .await;
    let records = &passed(&result).records;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["patch"], page[4].as_str());
    assert_eq!(thread_ids(&records[0]), ["T_4"]);

    // The same on a later page: the cursor counts the files of the pages before it.
    let two: String = ["a", "b"]
        .iter()
        .flat_map(|name| (0..5).map(move |n| (name, n)))
        .map(|(name, n)| added_diff(&format!("{name}-{n}"), &"x".repeat(194_000)))
        .collect();
    let answer = || {
        let nodes = (0..5).map(|n| thread(n, &format!("b-{n}"), 10, &"z".repeat(4_000)));
        threads_answer(5, nodes.collect())
    };
    let mut cursor = None;
    for (files, next) in [(5, Some(5)), (4, Some(9)), (1, None)] {
        let result = fixture
            .reviewed(DIFF, cursor.as_deref(), diff_answer(&two), [answer()])
            .await;
        assert_eq!(passed(&result).records.len(), files);
        cursor = next.map(|index| diff_cursor(&two, index));
        assert_diff_offer(&result.0, cursor.as_deref());
    }

    // An error takes room too.
    let result = fixture
        .reviewed_diff(&page.concat(), [CliAnswer::denied()])
        .await;
    let records = without_reviews(&result, "source_failed", NEEDS_REVIEW_SOURCE);
    assert!(result.0.envelope().to_string().len() <= RESULT_MAX_BYTES);
    assert!(records.len() >= 4);

    // Two paths of 4,096 bytes beside a full patch.
    let (old, new) = ("a".repeat(4_096), "b".repeat(4_096));
    let renamed = format!(
        "diff --git a/{old} b/{new}\nsimilarity index 50%\nrename from {old}\nrename to {new}\nindex abcd123..abcd124 100644\n--- a/{old}\n+++ b/{new}\n@@ -0,0 +1 @@\n+{}\n",
        "x".repeat(200_000)
    );
    let nodes = (0..100).map(|n| thread(n, &old, 10, &"w".repeat(4_000)));
    let result = fixture
        .reviewed_diff(&renamed, [threads_answer(100, nodes.collect())])
        .await;
    let record = &passed(&result).records[0];
    assert_eq!(record["truncated"], true);
    assert_clipped_prefix(&renamed, &record["patch"], 196_608);
    assert!(record.to_string().len() <= 262_144);
    assert_eq!(record["threads"]["total"], 100);
    assert!(!thread_ids(record).is_empty());
}

#[tokio::test]
async fn people_and_states_are_mapped() {
    let fixture = Fixture::new();
    let mut hidden = thread(1, "file", 3, "Secret words");
    hidden["latest"]["nodes"][1]["isMinimized"] = json!(true);
    hidden["latest"]["nodes"][2]["author"] = Value::Null;
    let mut mine = thread(2, "file", 1, "Not sent");
    mine["first"]["nodes"][0]["state"] = json!("PENDING");
    mine["latest"]["nodes"][0]["state"] = json!("PENDING");
    let mut mixed = thread(3, "file", 2, "Sent");
    mixed["latest"]["nodes"][1]["state"] = json!("PENDING");
    mixed["latest"]["nodes"][1]["body"] = json!("Not sent");
    let answer = threads_answer(3, vec![hidden, mine, mixed]);
    let result = fixture
        .reviewed_diff(&added_diff("file", "new"), [answer])
        .await;
    let record = &passed(&result).records[0];
    assert_eq!(thread_ids(record), ["T_1", "T_3"]);
    assert_eq!(record["threads"]["all"], json!({"total": 2, "loaded": 2}));
    assert!(!record.to_string().contains("Not sent"));
    let comments = &item(record, "T_1")["comments"];
    assert_eq!(comments[1]["hidden"], true);
    assert_eq!(comments[1]["body_markdown"], "");
    assert_eq!(comments[2]["author"], "ghost");
    assert_eq!(comments[2]["body_markdown"], "Secret words");
    assert_eq!(item(record, "T_3")["comments_total"], 1);
}

#[tokio::test]
async fn an_unapproved_review_source_leaves_the_diff() {
    let fixture = Fixture::new();
    let patch = added_diff("file", "new");
    let result = fixture.reviewed_diff(&patch, [CliAnswer::denied()]).await;
    let records = without_reviews(&result, "source_failed", NEEDS_REVIEW_SOURCE);
    assert_eq!(
        records,
        [diff_record("file", "Added", &patch, false, [1, 0])]
    );
    assert_diff_offer(&result.0, None);
    assert_eq!(fixture.review_calls().len(), 1);
}

#[tokio::test]
async fn a_failed_review_source_leaves_the_diff() {
    let fixture = Fixture::new();
    let patch = added_diff("file", "new");
    let backoff = || refused_review(CliErrorCode::RateLimited, "a backoff");
    let malformed = gh_json(REVIEW_SOURCE, &json!({"data": {"repository": null}}));
    let bad = |change: fn(&mut Value)| {
        let mut node = thread(1, "file", 1, "Why?");
        change(&mut node);
        threads_answer(1, vec![node])
    };
    let unusable = "Reviewers' comments: gh api graphql returned unusable data.";
    for (answers, code, message) in [
        (
            vec![refused_review(CliErrorCode::SourceTimeout, "a timeout")],
            "source_timeout",
            "Reviewers' comments: gh didn't answer in time",
        ),
        (
            vec![backoff(), backoff()],
            "rate_limited",
            "Reviewers' comments: gh is waiting out its backoff",
        ),
        (
            vec![refused_review(
                CliErrorCode::SourceFailed,
                "github-pr-review: the command exited with status 4",
            )],
            "auth_required",
            "Reviewers' comments: gh isn't signed in to GitHub on this host: run gh auth login",
        ),
        (
            vec![refused_review(
                CliErrorCode::SourceFailed,
                "github-pr-review: the command exited with status 1",
            )],
            "source_failed",
            "Reviewers' comments: github-pr-review: the command exited with status 1",
        ),
        (vec![malformed], "source_failed", unusable),
        // One value the daemon would refuse costs the threads, not the result.
        (
            vec![bad(|node| {
                node["first"]["nodes"][0]["createdAt"] = json!("yesterday")
            })],
            "source_failed",
            unusable,
        ),
        (
            vec![bad(|node| {
                node["first"]["nodes"][0]["url"] = json!("http://example.com/1")
            })],
            "source_failed",
            unusable,
        ),
        (
            vec![bad(|node| {
                node["first"]["nodes"][0]["url"] = json!(format!("{PR_URL}#discussion_%ZZ"))
            })],
            "source_failed",
            unusable,
        ),
        (
            vec![bad(|node| {
                node["first"]["nodes"][0]["createdAt"] = json!("2026-02-30T00:00:00Z")
            })],
            "source_failed",
            unusable,
        ),
        (
            vec![bad(|node| node["id"] = json!(""))],
            "source_failed",
            unusable,
        ),
    ] {
        let result = fixture.reviewed_diff(&patch, answers).await;
        let records = without_reviews(&result, code, message);
        assert_eq!(
            records,
            [diff_record("file", "Added", &patch, false, [1, 0])]
        );
    }
}

const LATE: &str = "Reviewers' comments: gh didn't answer in time";

/// A fixture whose sources take so many milliseconds of the loader's own clock.
fn slow(source: u64, reviews: u64) -> Fixture {
    Fixture {
        clock: Some(RunClock {
            source,
            reviews,
            step: 0,
        }),
        ..Fixture::new()
    }
}

#[tokio::test]
async fn slow_threads_never_cost_the_diff() {
    // The loaders leave the threads and reviews out after 7 s, for the sake of a run's last 3 s.
    assert_eq!(LoaderLimits::default().time_limit, Duration::from_secs(10));
    let patch = added_diff("file", "new");
    // A patch that took 5 s: the threads aren't asked for.
    let fixture = slow(5_000, 0);
    let result = fixture.reviewed_diff(&patch, [shipped_threads()]).await;
    without_reviews(&result, "source_timeout", LATE);
    assert!(fixture.review_calls().is_empty());
    // Both slow: the patch just in time, then threads that use up their own 4 s.
    let fixture = slow(4_999, 4_000);
    let timeout = refused_review(CliErrorCode::SourceTimeout, "a timeout");
    let result = fixture.reviewed_diff(&patch, [timeout]).await;
    without_reviews(&result, "source_timeout", LATE);
    assert_eq!(fixture.review_calls().len(), 1);
    // A too large answer that came late isn't asked for again.
    let fixture = slow(2_600, 2_600);
    let result = fixture.reviewed_diff(&patch, [too_large()]).await;
    without_reviews(
        &result,
        "source_failed",
        "Reviewers' comments: github-pr-review: the command wrote more than 2000000 bytes; its output was refused",
    );
    assert_eq!(fixture.review_calls().len(), 1);

    let detail = || gh_json(PR_DETAIL.source, &pr_export("acme/space-repo"));
    let fixture = slow(5_000, 0);
    let result = fixture.reviewed(PR_DETAIL, None, detail(), []).await;
    without_reviews(&result, "source_timeout", LATE);
    assert!(fixture.review_calls().is_empty());
    // Late reviews leave the details as they are without any; 1 ms earlier they are in them.
    let whole = Fixture::new().reviewed(PR_DETAIL, None, detail(), []).await;
    // More reviews than were loaded, so there is a total to leave out too.
    let mut data: Value =
        serde_json::from_str(include_str!("fixtures/github-reviews/reviews.json")).unwrap();
    data["data"]["repository"]["pullRequest"]["reviews"]["totalCount"] = json!(63);
    let answer = || gh_json(REVIEW_SOURCE, &data);
    let late = slow(3_500, 3_500)
        .reviewed(PR_DETAIL, None, detail(), [answer()])
        .await;
    assert_eq!(
        without_reviews(&late, "source_timeout", LATE),
        passed(&whole).records.as_slice()
    );
    // The same 1 ms before the reviews would no longer be asked for.
    for (source, reviews) in [(3_500, 3_499), (4_999, 0)] {
        let result = slow(source, reviews)
            .reviewed(PR_DETAIL, None, detail(), [answer()])
            .await;
        let record = &passed(&result).records[0];
        assert!(!record["reviews"].as_array().unwrap().is_empty());
        assert!(record["reviews_total"].is_u64());
    }
}

/// Reading and attaching large threads could take the rest of the run, so the loader gives up at
/// 7 s, wherever it is. The page then has every file, and none keeps the threads it had got.
#[tokio::test]
async fn threads_that_come_late_leave_the_whole_diff() {
    let page = five_files()[..4].concat() + &added_diff("f-4", &"x".repeat(194_000));
    let nodes = (0..100)
        .map(|n| thread(n, &format!("f-{}", n % 5), 10, &"y".repeat(1_500)))
        .collect::<Vec<_>>();
    let answer = || threads_answer(100, nodes.clone());
    // In time, the threads take the room of the last two files, which go to the next page.
    let result = slow(3_500, 3_499).reviewed_diff(&page, [answer()]).await;
    let records = &passed(&result).records;
    assert_eq!(records.len(), 3);
    assert!(records.iter().all(|r| r.get("threads").is_some()));
    assert!(result.0.envelope()["page"]["next_cursor"].is_string());
    // Every reading takes 1 ms here, so 7 s strike `left` readings after the answer: as it comes,
    // while the threads are read, while they are attached, and at the last look.
    for left in [1, 50, 105, 108, 109] {
        let fixture = Fixture {
            clock: Some(RunClock {
                source: 3_500,
                reviews: 3_500 - left,
                step: 1,
            }),
            ..Fixture::new()
        };
        let result = fixture.reviewed_diff(&page, [answer()]).await;
        if left == 109 {
            // The last look was still in time.
            assert_eq!(passed(&result).records.len(), 3);
            continue;
        }
        let records = without_reviews(&result, "source_timeout", LATE);
        assert_eq!(records.len(), 5, "{left}");
        assert!(result.0.envelope()["page"]["next_cursor"].is_null());
    }
}

/// The same with the real clock, which moves while a loader waits. A slow machine only makes the
/// patch later still.
#[tokio::test]
async fn a_really_slow_patch_asks_for_no_threads() {
    let fixture = Fixture {
        clock: None,
        ..Fixture::new()
    };
    *fixture.sources.delay.lock().unwrap() = Duration::from_millis(5_100);
    let result = fixture
        .reviewed_diff(&added_diff("file", "new"), [shipped_threads()])
        .await;
    without_reviews(&result, "source_timeout", LATE);
    assert!(fixture.review_calls().is_empty());
}

#[tokio::test]
async fn a_patch_of_control_characters_fits_the_heap() {
    // Each is six bytes in the JSON the daemon hands over, 12 MB in all.
    let patch = added_diff("file", &format!("Ω{}", "\u{1}".repeat(1_990_000)));
    let (result, _) = Fixture::new()
        .reviewed_diff(&patch, [threads_answer(0, Vec::new())])
        .await;
    assert_eq!(result.valid().records[0]["truncated"], true);
}

#[tokio::test]
async fn a_huge_discussion_never_costs_the_diff() {
    let fixture = Fixture::new();
    // One character outside Latin-1 makes QuickJS store two bytes for every one.
    let wide = "Ω";
    let one = added_diff("file", &format!("{wide}{}", "x".repeat(1_990_000)));
    let many: String = (0..200)
        .map(|n| {
            added_diff(
                &format!("file-{n}"),
                &format!("{wide}{}", "x".repeat(9_800)),
            )
        })
        .collect();
    let answers = [
        // Long hunks, long bodies, and escapes, which take more room once parsed.
        (0..100)
            .map(|n| {
                let mut node = thread(n, "file", 1, "Why?");
                node["first"]["nodes"][0]["diffHunk"] = json!(format!(
                    "@@ -0,0 +1 @@\n{}\n+new",
                    "+abcdefg\n".repeat(1_900) + wide
                ));
                node
            })
            .collect::<Vec<_>>(),
        (0..100)
            .map(|n| {
                thread(
                    n,
                    &format!("file-{n}"),
                    10,
                    &format!("{wide}{}", "y".repeat(1_500)),
                )
            })
            .collect(),
        vec![thread(
            1,
            "file",
            0,
            &format!("{wide}{}", "z".repeat(1_900_000)),
        )],
    ];
    for patch in [&one, &many] {
        assert!(
            (1_900_000..2_000_000).contains(&patch.len()),
            "{}",
            patch.len()
        );
        for nodes in &answers {
            let answer = threads_answer(100, nodes.clone());
            let CliAnswer {
                result: Ok(CliValue::Json(text)),
                ..
            } = &answer
            else {
                unreachable!()
            };
            assert!(
                (1_600_000..2_000_000).contains(&text.len()),
                "{}",
                text.len()
            );
            let result = fixture.reviewed_diff(patch, [answer]).await;
            let valid = result.0.valid();
            assert_eq!(result.1, Some(LoaderViewVerdict::Passed));
            assert!(!valid.records.is_empty());
            assert!(patch.starts_with(valid.records[0]["patch"].as_str().unwrap()));
            // Running out of memory can't be caught, so it must not happen at all.
            assert!(valid.records[0].get("threads").is_some());
            assert!(valid.errors.is_empty(), "{:?}", valid.errors);
        }
    }
}

#[tokio::test]
async fn a_failed_patch_asks_for_no_threads() {
    let fixture = Fixture::new();
    let result = fixture
        .reviewed(DIFF, None, CliAnswer::denied(), [shipped_threads()])
        .await;
    assert_failure(&result.0, RunErrorCode::NotApproved);
    assert!(fixture.review_calls().is_empty());
    let failed = CliAnswer::refused(DIFF.source, CliErrorCode::SourceTimeout, "late".into());
    let result = fixture
        .reviewed(DIFF, None, failed, [shipped_threads()])
        .await;
    assert_pr_error(&result, DIFF, "source_timeout", "gh didn't answer in time");
    assert!(fixture.review_calls().is_empty());
    for (patch, message) in [("not a patch\n", Some(BAD_DIFF)), ("", None)] {
        let result = fixture.reviewed_diff(patch, [shipped_threads()]).await;
        match message {
            Some(message) => assert_pr_error(&result, DIFF, "source_failed", message),
            None => assert!(passed(&result).records.is_empty()),
        }
        assert!(fixture.review_calls().is_empty());
    }
}

#[tokio::test]
async fn a_huge_discussion_is_asked_for_again_smaller() {
    let fixture = Fixture::new();
    // The second run finds the large request backing off after the first one's refusal.
    let backoff = refused_review(CliErrorCode::RateLimited, "a backoff");
    for first in [too_large(), backoff] {
        let nodes = (0..30).map(|n| thread(n, "file", 1, "Why?")).collect();
        let answers = [first, threads_answer(214, nodes)];
        let result = fixture
            .reviewed_diff(&added_diff("file", "new"), answers)
            .await;
        let threads = &passed(&result).records[0]["threads"];
        assert_eq!(threads["all"], json!({"total": 214, "loaded": 30}));
        let asked: Vec<_> = fixture
            .review_calls()
            .iter()
            .map(|slots| slots["threads"].clone())
            .collect();
        assert_eq!(asked, ["threads=100", "threads=30"]);
    }
    let result = fixture
        .reviewed_diff(&added_diff("file", "new"), [too_large(), too_large()])
        .await;
    without_reviews(
        &result,
        "source_failed",
        "Reviewers' comments: github-pr-review: the command wrote more than 2000000 bytes; its output was refused",
    );
    assert_eq!(fixture.review_calls().len(), 2);
}

#[tokio::test]
async fn another_pull_requests_threads_are_refused() {
    let fixture = Fixture::new();
    let none = json!({"totalCount": 0, "nodes": []});
    for url in [
        "https://github.com/acme/space-repo/pull/43",
        "https://github.com/acme/other/pull/42",
        "https://github.example/acme/space-repo/pull/42",
    ] {
        let threads = json!({"totalCount": 1, "nodes": [thread(1, "file", 1, "Why?")]});
        let answer = || review_answer(url, threads.clone(), none.clone());
        let message = "Reviewers' comments: gh api graphql returned unusable data.";
        let result = fixture
            .reviewed_diff(&added_diff("file", "new"), [answer()])
            .await;
        without_reviews(&result, "source_failed", message);
        let detail = gh_json(PR_DETAIL.source, &pr_export("acme/space-repo"));
        let result = fixture.reviewed(PR_DETAIL, None, detail, [answer()]).await;
        without_reviews(&result, "source_failed", message);
    }
}

#[test]
fn the_review_slots_take_only_names() {
    let settings = parse_host_settings(&readme_settings()).unwrap();
    let entry = settings.entry(REVIEW_SOURCE).unwrap();
    assert_eq!(entry.program, "/opt/homebrew/bin/gh");
    assert_eq!(entry.output, Some(OutputFormat::Json));
    assert_eq!((entry.timeout_ms, entry.ttl_ms), (Some(4000), Some(0)));
    assert!(entry.env.is_empty() && entry.mode.is_none());
    // The guided setup declares the sources from this file instead. A run that starts
    // its last review call just before 5 s still ends within its 10 s.
    let shipped: Value = serde_json::from_str(file_text("sources.json").as_ref()).unwrap();
    for label in [REVIEW_SOURCE, BRANCH_SOURCE] {
        let mut entries = shipped["cli"].as_array().unwrap().iter();
        let entry = entries.find(|entry| entry["label"] == label).unwrap();
        assert_eq!(entry["timeout_ms"], 4000, "{label}");
        assert_eq!(settings.entry(label).unwrap().timeout_ms, Some(4000));
    }
    let query = entry
        .args
        .iter()
        .find_map(|word| match word {
            ArgWord::Literal(text) => text.strip_prefix("query="),
            ArgWord::Slot(_) => None,
        })
        .unwrap();
    // One read-only operation.
    assert!(query.starts_with("query(") && !query.contains("mutation"));
    let good = json!({"owner": "owner=123", "name": "name=.github", "number": "number=42",
        "threads": "threads=100", "reviews": "reviews=0"});
    let word = |text: &str| text.to_owned();
    assert_eq!(
        entry.resolve(Some(&good.to_string())).unwrap(),
        [
            word("api"),
            word("graphql"),
            word("--hostname"),
            word("github.com"),
            word("-f"),
            format!("query={query}"),
            // `-f` sends the value as text, also when it looks like a number.
            word("-f"),
            word("owner=123"),
            word("-f"),
            word("name=.github"),
            word("-F"),
            word("number=42"),
            word("-F"),
            word("threads=100"),
            word("-F"),
            word("reviews=0"),
        ]
    );
    for (slot, bad) in [
        ("owner", "owner=@file"),
        ("owner", "owner=a b"),
        ("owner", "owner="),
        ("owner", "name=acme"),
        ("owner", "acme"),
        ("owner", "owner=a=b"),
        ("name", "name=@file"),
        ("name", "name=a b"),
        ("name", "name=.."),
        ("name", "name=a/b"),
        ("name", "name=a\n"),
        ("number", "number=0"),
        ("number", "number=@1"),
        ("number", "number=1 "),
        ("threads", "threads=99"),
        ("reviews", "reviews=100"),
    ] {
        let mut slots = good.clone();
        slots[slot] = json!(bad);
        assert!(entry.resolve(Some(&slots.to_string())).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn reviews_are_in_the_details() {
    let fixture = Fixture::new();
    let detail = |data: &Value| gh_json(PR_DETAIL.source, data);
    let export = pr_export("acme/space-repo");
    let shipped = fixture_answer(include_str!("fixtures/github-reviews/reviews.json"));
    let result = fixture
        .reviewed(PR_DETAIL, None, detail(&export), [shipped])
        .await;
    assert_eq!(
        fixture.review_calls(),
        [
            json!({"owner": "owner=acme", "name": "name=space-repo", "number": "number=42",
            "threads": "threads=0", "reviews": "reviews=50"})
        ]
    );
    let record = &passed(&result).records[0];
    let review = |n: u32, author: &str, state: &str, body: &str| {
        json!({"author": author, "state": state, "body_markdown": body,
            "submitted_at": format!("2026-12-0{n}T10:00:00Z"),
            "url": format!("{PR_URL}#pullrequestreview-{n}")})
    };
    assert_eq!(
        record["reviews"],
        json!([
            review(1, "ada", "Commented", "A few questions."),
            review(2, "bo", "Changes requested", "Please clamp it."),
            review(4, "ghost", "Dismissed", "Out of date."),
            review(5, "bo", "Approved", ""),
        ])
    );
    assert!(record.get("reviews_total").is_none());

    // Over 50, with long texts, beside a body and comments that fill the record.
    let native = |n: u64, body: &str| {
        json!({"state": "APPROVED", "body": body, "author": {"login": "ada"},
            "submittedAt": format_rfc3339_ms(NOW + n * 1_000),
            "url": format!("{PR_URL}#pullrequestreview-{n}"), "comments": {"totalCount": 0}})
    };
    let mut full = export;
    full["body"] = json!("b".repeat(70_000));
    full["comments"] = json!((0..20)
        .map(|_| gh_comment("ada", DETAIL_UPDATED, &"c".repeat(16_000)))
        .collect::<Vec<_>>());
    let none = json!({"totalCount": 0, "nodes": []});
    let run = async |nodes: Vec<Value>, total: u64| {
        let reviews = json!({"totalCount": total, "nodes": nodes});
        let answer = review_answer(PR_URL, none.clone(), reviews);
        let result = fixture
            .reviewed(PR_DETAIL, None, detail(&full), [answer])
            .await;
        let record = passed(&result).records[0].clone();
        assert!(record.to_string().len() <= 262_144);
        assert_eq!(record["body_markdown"].as_str().unwrap().len(), 65_536);
        assert_eq!(record["comments_total"], 20);
        assert!(!record["comments"].as_array().unwrap().is_empty());
        record
    };
    let record = run((0..50).map(|n| native(n, "Fine.")).collect(), 63).await;
    assert_eq!(record["reviews"].as_array().unwrap().len(), 50);
    assert_eq!(record["reviews_total"], 63);
    // More than were asked for: the latest 50 stay.
    let record = run((0..51).map(|n| native(n, "Fine.")).collect(), 51).await;
    assert_eq!(record["reviews"].as_array().unwrap().len(), 50);
    assert_eq!(
        record["reviews"][0]["url"],
        format!("{PR_URL}#pullrequestreview-1").as_str()
    );
    assert_eq!(record["reviews_total"], 51);
    let long = "é".repeat(10_000);
    let record = run((0..6).map(|n| native(n, &long)).collect(), 6).await;
    let reviews = record["reviews"].as_array().unwrap();
    assert!(record["reviews"].to_string().len() <= 65_536);
    // The latest stay, each cut at 16,384 bytes.
    assert_eq!(reviews.len(), 3);
    assert_eq!(record["reviews_total"], 6);
    assert_eq!(
        reviews[2]["url"],
        format!("{PR_URL}#pullrequestreview-5").as_str()
    );
    assert_eq!(reviews[2]["body_markdown"], "é".repeat(8_192));
}

#[tokio::test]
async fn details_survive_without_reviews() {
    let fixture = Fixture::new();
    let detail = || gh_json(PR_DETAIL.source, &pr_export("acme/space-repo"));
    let whole = fixture.reviewed(PR_DETAIL, None, detail(), []).await;
    let whole = &passed(&whole).records;
    assert!(whole[0].get("reviews").is_none());
    let none = json!({"totalCount": 0, "nodes": []});
    let odd = |at: &str, url: &str| {
        let review = json!({"state": "APPROVED", "body": "", "author": null, "submittedAt": at,
            "url": url});
        let reviews = json!({"totalCount": 1, "nodes": [review]});
        (
            review_answer(PR_URL, none.clone(), reviews),
            "source_failed",
            "Reviewers' comments: gh api graphql returned unusable data.",
        )
    };
    for (answer, code, message) in [
        (CliAnswer::denied(), "source_failed", NEEDS_REVIEW_SOURCE),
        (
            refused_review(CliErrorCode::SourceTimeout, "a timeout"),
            "source_timeout",
            "Reviewers' comments: gh didn't answer in time",
        ),
        (
            too_large(),
            "source_failed",
            "Reviewers' comments: github-pr-review: the command wrote more than 2000000 bytes; its output was refused",
        ),
        odd("yesterday", PR_URL),
        odd("2026-02-30T00:00:00Z", PR_URL),
        odd(DETAIL_UPDATED, &format!("{PR_URL}#%ZZ")),
    ] {
        let result = fixture
            .reviewed(PR_DETAIL, None, detail(), [answer])
            .await;
        assert_eq!(without_reviews(&result, code, message), whole.as_slice());
    }
    let result = fixture
        .reviewed(PR_DETAIL, None, CliAnswer::denied(), [])
        .await;
    assert_failure(&result.0, RunErrorCode::NotApproved);
    assert!(fixture.review_calls().is_empty());
}

#[tokio::test]
async fn text_is_measured_as_the_daemon_measures_it() {
    // A control character counts as six bytes, a line break and a tab too.
    let fixture = Fixture::new();
    let body = format!("{}\n", "x".repeat(22)).repeat(150);
    let mut node = thread(1, "file", 1, &body);
    let line = format!("{}{}", "\t".repeat(11), "x".repeat(360));
    node["first"]["nodes"][0]["diffHunk"] = json!(format!("@@ -0,0 +1 @@\n+{line}"));
    node["first"]["nodes"][0]["author"]["login"] = json!("a\t".repeat(50));
    let result = fixture
        .reviewed_diff(&added_diff("file", "new"), [threads_answer(1, vec![node])])
        .await;
    let item = &passed(&result).records[0]["threads"]["items"][0];
    let comment = &item["comments"][0];
    let kept = comment["body_markdown"].as_str().unwrap();
    // 28 bytes a line: 142 lines and most of another.
    assert_eq!(kept, &body[..142 * 23 + 22]);
    assert_eq!(comment["cut"], true);
    assert_eq!(comment["author"], "a\t".repeat(36) + "a");
    let quoted = &item["was"]["lines"][0];
    assert_eq!(quoted["text"], line[..11 + 334]);
    assert_eq!(quoted["cut"], true);
}

#[tokio::test]
async fn more_threads_than_asked_for_leave_the_diff() {
    let fixture = Fixture::new();
    let mut nodes: Vec<_> = (0..102).map(|n| thread(n, "file", 1, "Why?")).collect();
    nodes[50]["isResolved"] = json!(true);
    let result = fixture
        .reviewed_diff(&added_diff("file", "new"), [threads_answer(102, nodes)])
        .await;
    let record = &passed(&result).records[0];
    let ids = thread_ids(record);
    assert_eq!(ids.len(), 100);
    // The resolved one goes first, then the oldest.
    assert!(!ids.contains(&"T_50") && !ids.contains(&"T_0") && ids.contains(&"T_1"));
    assert_eq!(record["threads"]["total"], 102);
}

/// Repeatable random numbers (splitmix64).
struct Dice {
    state: u64,
    /// How many values are odd: one in this many, or none.
    odd: Option<u64>,
}

impl Dice {
    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }

    fn pick<T: Clone>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u64) as usize].clone()
    }

    /// A number near `limit` or a small one.
    fn near(&mut self, limit: u64) -> u64 {
        match self.below(3) {
            0 => self.below(limit.min(12) + 1),
            1 => self.below(limit + 1),
            _ => (limit + self.below(7)).saturating_sub(3),
        }
    }

    /// Text whose size as the daemon counts it is near `limit`: plain, odd or mixed characters.
    fn text(&mut self, limit: u64) -> String {
        const ODD: [char; 22] = [
            '\0',
            '\u{1}',
            '\u{8}',
            '\t',
            '\n',
            '\u{b}',
            '\u{c}',
            '\r',
            '\u{1b}',
            '\u{1f}',
            '"',
            '\\',
            '\u{7f}',
            '\u{85}',
            'é',
            '\u{200d}',
            '\u{2028}',
            '\u{202e}',
            '\u{feff}',
            '\u{fffd}',
            '🙂',
            '\u{10ffff}',
        ];
        let target = self.near(limit) as usize;
        let plain = self.pick(&[0, 1, 2, 20, 200]);
        let alphabet = [self.pick(&ODD), self.pick(&ODD), self.pick(&ODD)];
        let mut text = String::new();
        let mut size = 0;
        while size < target {
            let c = if self.below(plain + 1) == 0 {
                self.pick(&alphabet)
            } else {
                self.pick(&['a', ' ', '`', '<', '/'])
            };
            size += match c {
                '\0'..='\u{1f}' => 6,
                '"' | '\\' => 2,
                other => other.len_utf8(),
            };
            text.push(c);
        }
        text
    }

    /// A value the daemon takes, or now and then an odd one.
    fn or_odd(&mut self, good: Value, bad: &[Value]) -> Value {
        if self.odd.is_some_and(|n| self.one_in(n)) {
            self.pick(bad)
        } else {
            good
        }
    }

    fn url(&mut self) -> Value {
        let tail = self.pick(&["", "#discussion_r1", "?q=%20a%2F", "#é", "/a[b]", "#a\"b"]);
        let good = match self.below(20) {
            0 => format!("{PR_URL}#{}", "u".repeat(4_000)),
            _ => format!("{PR_URL}{tail}"),
        };
        let long = format!("{PR_URL}#{}", "u".repeat(4_096));
        let bad = [
            "",
            "https://",
            "http://example.com/",
            "HTTPS://example.com/",
            "javascript:alert(1)",
            "https://github.com/%ZZ",
            "https://github.com/#%2",
            "https://999.999.999.999/",
            "https://a b/",
            "https://github.com/a\nb",
            "https://github.com\\a",
            "https://[::1/",
            "https://-.xn--a/",
            " https://github.com/",
            "https://github.com:99999/",
            &long,
        ]
        .map(|url| json!(url));
        let bad = [&bad[..], &[Value::Null, json!(7)]].concat();
        self.or_odd(json!(good), &bad)
    }

    fn time(&mut self) -> Value {
        let good = match self.below(6) {
            0 => json!("2024-02-29T23:59:59Z"),
            1 => json!("2026-12-01T10:00:00.123456789Z"),
            2 => json!("2026-12-01T10:00:00+14:00"),
            _ => json!(format_rfc3339_ms(NOW - self.below(1 << 40))),
        };
        let bad = [
            "",
            "yesterday",
            "2026-00-01T00:00:00Z",
            "2026-02-30T00:00:00Z",
            "2025-02-29T00:00:00Z",
            "2026-19-39T29:00:00Z",
            "2026-12-01T24:00:00Z",
            "2026-12-01T10:00:61Z",
            "2026-12-01",
            "2026-12-01T10:00:00",
            "+12026-12-01T10:00:00Z",
        ]
        .map(|time| json!(time));
        let bad = [&bad[..], &[Value::Null, json!(0)]].concat();
        self.or_odd(good, &bad)
    }

    fn line(&mut self) -> Value {
        let good = match self.below(6) {
            0 => Value::Null,
            1 => json!(9_007_199_254_740_991_u64 - self.below(3)),
            _ => json!(1 + self.below(60)),
        };
        let bad = [
            json!(0),
            json!(-1),
            json!(1.5),
            json!(1e300),
            json!("3"),
            json!(u64::MAX),
        ];
        self.or_odd(good, &bad)
    }

    fn author(&mut self, limit: u64) -> Value {
        let good = match self.below(5) {
            0 => Value::Null,
            1 => json!({"login": ""}),
            2 => json!({"login": self.text(limit)}),
            _ => json!({"login": "ada"}),
        };
        self.or_odd(
            good,
            &[json!({}), json!([]), json!({"login": null}), json!("ada")],
        )
    }

    fn hunk(&mut self) -> String {
        let mut hunk = self
            .pick(&["@@ -1,9 +1,9 @@ fn", "@@ -0,0 +1 @@", "@@ odd", ""])
            .to_owned();
        for _ in 0..self.near(20) {
            hunk.push('\n');
            hunk.push_str(self.pick(&["+", "-", " ", "\\ No newline", "", "?"]));
            let limit = self.pick(&[8, 8, 8, 400]);
            hunk.push_str(&self.text(limit).replace('\n', "\r"));
        }
        hunk
    }

    fn comment(&mut self, long: bool) -> Value {
        let limit = if long { 4_000 } else { 40 };
        json!({
            "id": format!("C_{}", self.below(1 << 50)), "url": self.url(),
            "body": self.text(limit), "createdAt": self.time(),
            "state": self.pick(&["SUBMITTED", "SUBMITTED", "SUBMITTED", "SUBMITTED", "PENDING"]),
            "isMinimized": self.one_in(8), "author": self.author(256),
        })
    }

    fn thread(&mut self, path: &str, long: bool) -> Value {
        let mut first = self.comment(long);
        first["diffHunk"] = json!(self.hunk());
        let latest: Vec<_> = (0..self.below(if long { 11 } else { 3 }))
            .map(|_| self.comment(long))
            .collect();
        let side = |dice: &mut Self| dice.pick(&["LEFT", "RIGHT"]);
        let id = match self.below(10) {
            0 => json!("i".repeat(256)),
            _ => json!(format!("T_{}", self.below(1 << 50))),
        };
        json!({
            "id": self.or_odd(id, &[json!(""), Value::Null, json!("i".repeat(257))]),
            "isResolved": self.one_in(3), "isOutdated": self.one_in(4),
            "subjectType": self.pick(&["LINE", "LINE", "LINE", "FILE"]), "path": path,
            "line": self.line(), "startLine": self.line(),
            "originalLine": self.line(), "originalStartLine": self.line(),
            "diffSide": side(self),
            "startDiffSide": if self.one_in(2) { Value::Null } else { json!(side(self)) },
            "first": {"totalCount": latest.len() as u64 + 1 + self.below(3), "nodes": [first]},
            "latest": {"nodes": latest},
        })
    }

    fn total(&mut self, count: usize) -> Value {
        let good = json!(count as u64 + self.below(3));
        self.or_odd(
            good,
            &[json!(-1), Value::Null, json!(0.5), json!(1e300), json!("1")],
        )
    }
}

/// The records are drawn with the reviewers' words, or, only when `odd`, with one error instead.
/// Answers whether the words are there.
fn survived(seed: u64, odd: bool, result: &(Executed, Option<LoaderViewVerdict>)) -> bool {
    let RunReport::Valid(valid) = &result.0.report else {
        panic!("seed {seed}: {:?}", result.0.report);
    };
    assert_eq!(result.1, Some(LoaderViewVerdict::Passed), "seed {seed}");
    let unusable = json!([{"source": REVIEW_SOURCE, "code": "source_failed",
        "message": "Reviewers' comments: gh api graphql returned unusable data."}]);
    if valid.errors.is_empty() {
        return true;
    }
    assert!(odd, "seed {seed}: {:?}", valid.errors);
    assert_eq!(json!(valid.errors), unusable, "seed {seed}");
    false
}

/// What reviewers and GitHub send is random here, through the shipped loaders and the daemon's
/// own checks. `COMBINE_REVIEW_SEEDS=<first>..<end>` runs others than the suite's.
#[tokio::test]
async fn no_review_costs_the_diff_or_the_details() {
    let seeds = std::env::var("COMBINE_REVIEW_SEEDS").unwrap_or_else(|_| "0..40".to_owned());
    let (first, end) = seeds.split_once("..").unwrap();
    let seeds = first.parse::<u64>().unwrap()..end.parse().unwrap();
    let fixture = Fixture::new();
    let small = [
        added_diff("file", "new"),
        added_diff("dir/other", "new"),
        MOVED_PATCH.to_owned(),
    ]
    .concat();
    let full = five_files()[..4].concat() + &added_diff("file", &"x".repeat(194_000));
    let plain: Vec<Vec<Value>> = {
        let mut plain = Vec::new();
        for patch in [&small, &full] {
            plain.push(
                passed(&fixture.reviewed_diff(patch, []).await)
                    .records
                    .clone(),
            );
        }
        plain
    };
    let none = json!({"totalCount": 0, "nodes": []});
    let (mut clean, mut kept, mut lost) = (0, 0, 0);
    for seed in seeds {
        let mut dice = Dice {
            state: seed,
            odd: None,
        };
        dice.odd = dice.pick(&[None, None, Some(12), Some(300), Some(3_000)]);
        let odd = dice.odd.is_some();
        let long = dice.one_in(3);
        let mut paths = vec![
            "file".to_owned(),
            "f-1".to_owned(),
            "src/was.rs".to_owned(),
            format!("gone/{}", dice.text(4_090)),
            dice.text(20),
        ];
        paths.truncate(dice.pick(&[1, 5]));
        let nodes: Vec<_> = (0..dice.near(100))
            .map(|_| {
                let path = dice.pick(&paths);
                dice.thread(&path, long)
            })
            .collect();
        let at = usize::from(dice.one_in(8));
        let patch = [&small, &full][at];
        let total = dice.total(nodes.len());
        let threads = json!({"totalCount": total, "nodes": nodes});
        let answer = review_answer(PR_URL, threads, none.clone());
        let result = fixture.reviewed_diff(patch, [answer]).await;
        let has_threads = survived(seed, odd, &result);
        let valid = result.0.valid();
        // The diff's own records are what they are without reviewers; a page may end sooner.
        let own = valid.records.len().min(plain[at].len());
        assert!(own > 0);
        for (record, plain) in valid.records.iter().zip(&plain[at]) {
            let mut record = record.clone();
            record.as_object_mut().unwrap().remove("threads");
            assert_eq!(&record, plain, "seed {seed}");
        }
        let next = &valid.page.as_ref().unwrap()["next_cursor"];
        assert_eq!(own < plain[at].len(), next.is_string(), "seed {seed}");

        let reviews: Vec<_> = (0..dice.near(50))
            .map(|_| {
                let limit = if long { 16_384 } else { 40 };
                let state = json!(dice.pick(&[
                    "APPROVED",
                    "CHANGES_REQUESTED",
                    "COMMENTED",
                    "DISMISSED",
                    "PENDING",
                ]));
                let state = dice.or_odd(state, &[json!("NEW"), json!("toString"), Value::Null]);
                json!({"state": state, "body": dice.text(limit), "author": dice.author(4_096),
                    "submittedAt": dice.time(), "url": dice.url()})
            })
            .collect();
        let total = dice.total(reviews.len());
        let reviews = json!({"totalCount": total, "nodes": reviews});
        let mut export = pr_export("acme/space-repo");
        if dice.one_in(4) {
            export["body"] = json!(dice.text(65_536));
            export["comments"] = json!((0..dice.near(100))
                .map(|_| gh_comment("ada", DETAIL_UPDATED, &dice.text(4_000)))
                .collect::<Vec<_>>());
        }
        let detail = || gh_json(PR_DETAIL.source, &export);
        let whole = fixture.reviewed(PR_DETAIL, None, detail(), []).await;
        let whole = &passed(&whole).records[0];
        let answer = review_answer(PR_URL, none.clone(), reviews);
        let result = fixture.reviewed(PR_DETAIL, None, detail(), [answer]).await;
        let has_reviews = survived(seed, odd, &result);
        let record = &result.0.valid().records[0];
        for name in ["pull_request", "body_markdown"] {
            assert_eq!(record[name], whole[name], "seed {seed}");
        }
        if !has_reviews {
            assert_eq!(record, whole, "seed {seed}");
        }
        for has in [has_threads, has_reviews] {
            match (odd, has) {
                (false, _) => clean += 1,
                (true, true) => kept += 1,
                (true, false) => lost += 1,
            }
        }
    }
    println!("{clean} clean, {kept} odd ones kept, {lost} left out");
    assert!(clean > 0 && kept > 0 && lost > 0);
}

/// `gh pr status` for a branch whose pull request is in `state`.
fn branch_pull(state: &str) -> CliAnswer {
    let current = json!({"number": 42, "url": PR_URL, "state": state});
    gh_json(
        "github-branch-pr",
        &json!({"currentBranch": current, "createdBy": []}),
    )
}

impl Fixture {
    async fn branch_review(
        &self,
        answer: CliAnswer,
        reviews: impl IntoIterator<Item = CliAnswer>,
    ) -> Executed {
        self.sources.reviews.lock().unwrap().extend(reviews);
        self.sources.review_calls.lock().unwrap().clear();
        let result = self
            .run_resolved_panel("branch-review", json!({}), None, None, answer)
            .await
            .unwrap();
        self.sources.reviews.lock().unwrap().clear();
        result
    }
}

#[tokio::test]
async fn branch_reviews_are_the_threads_of_the_branchs_open_pull_request() {
    let fixture = Fixture::new();
    let result = fixture
        .branch_review(
            branch_pull("OPEN"),
            [threads_answer(
                2,
                vec![thread(1, "src/a.rs", 1, "Why?"), thread(2, "b", 2, "No.")],
            )],
        )
        .await;
    assert_eq!(result.calls, [(BRANCH_SOURCE.to_owned(), Some(json!({})))]);
    assert_eq!(
        fixture.review_calls(),
        [
            json!({"owner": "owner=acme", "name": "name=space-repo", "number": "number=42",
            "threads": "threads=100", "reviews": "reviews=0"})
        ]
    );
    let valid = result.valid();
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    let files: Vec<_> = valid
        .records
        .iter()
        .map(|record| (&record["path"], &record["patch"], thread_ids(record)))
        .collect();
    assert_eq!(
        files,
        [
            (&json!("src/a.rs"), &json!(""), vec!["T_1"]),
            (&json!("b"), &json!(""), vec!["T_2"]),
        ]
    );
}

#[tokio::test]
async fn branch_reviews_say_how_many_threads_there_are_when_not_all_were_loaded() {
    let fixture = Fixture::new();
    let loaded = vec![thread(1, "src/a.rs", 1, "Why?"), thread(2, "b", 1, "No.")];
    let result = fixture
        .branch_review(branch_pull("OPEN"), [threads_answer(130, loaded)])
        .await;
    let valid = result.valid();
    assert_eq!(
        valid.records[0]["threads"]["all"],
        json!({"total": 130, "loaded": 2})
    );
    assert_eq!(valid.records[1]["threads"].get("all"), None);
}

#[tokio::test]
async fn a_slow_branch_lookup_asks_for_no_threads() {
    let threads = || threads_answer(1, vec![thread(1, "src/a.rs", 1, "Why?")]);
    let fixture = slow(5_000, 0);
    let result = fixture
        .branch_review(branch_pull("OPEN"), [threads()])
        .await;
    assert!(result.valid().records.is_empty());
    assert_eq!(
        result.valid().errors,
        [json!({"source": REVIEW_SOURCE, "code": "source_timeout", "message": LATE})]
    );
    assert!(fixture.review_calls().is_empty());
    let result = slow(4_999, 0)
        .branch_review(branch_pull("OPEN"), [threads()])
        .await;
    assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
    assert_eq!(thread_ids(&result.valid().records[0]), ["T_1"]);
}

#[tokio::test]
async fn branch_reviews_name_gh_pr_status_when_its_answer_cant_be_used() {
    let fixture = Fixture::new();
    let elsewhere = "https://github.example.com/acme/space-repo/pull/42";
    for current in [
        json!({"number": 42, "url": elsewhere, "state": "OPEN"}),
        json!({"number": 41, "url": PR_URL, "state": "OPEN"}),
        json!({"number": 42, "url": 7, "state": "OPEN"}),
        json!("open"),
    ] {
        let answer = gh_json("github-branch-pr", &json!({"currentBranch": current}));
        let result = fixture.branch_review(answer, []).await;
        let envelope = result.envelope();
        assert_eq!(envelope["errors"][0]["source"], BRANCH_SOURCE, "{current}");
        assert!(fixture.review_calls().is_empty(), "{current}");
    }
}

#[tokio::test]
async fn a_branch_without_an_open_pull_request_asks_for_no_threads() {
    let fixture = Fixture::new();
    let none = gh_json(
        "github-branch-pr",
        &json!({"currentBranch": null, "createdBy": []}),
    );
    for answer in [none, branch_pull("MERGED"), branch_pull("CLOSED")] {
        let result = fixture.branch_review(answer, []).await;
        assert!(result.valid().records.is_empty());
        assert!(result.valid().errors.is_empty());
        assert!(fixture.review_calls().is_empty());
    }
}

#[tokio::test]
async fn branch_reviews_say_what_they_could_not_read() {
    let fixture = Fixture::new();
    let result = fixture.branch_review(CliAnswer::denied(), []).await;
    assert!(
        matches!(result.report, RunReport::Failed(_)),
        "{:?}",
        result.report
    );
    assert!(fixture.review_calls().is_empty());

    let result = fixture
        .branch_review(branch_pull("OPEN"), [CliAnswer::denied()])
        .await;
    let envelope = result.envelope();
    assert_eq!(envelope["errors"][0]["source"], REVIEW_SOURCE);
    assert_eq!(envelope["errors"][0]["message"], NEEDS_REVIEW_SOURCE);
}

/// The head commit of the made-up pull request.
const HEAD: &str = "1111111111111111111111111111111111111111";
const STALE_DIFF: &str = "Diff continuation is no longer valid; refresh to load the first page.";

const BLOB: &str = "2222222222222222222222222222222222222222";
const NO_BLOB: &str = "0000000000000000000000000000000000000000";
/// The line above the hunks of a listed file that is still there.
const CHANGED: &str =
    "index 0000000000000000000000000000000000000000..2222222222222222222222222222222222222222\n";
/// The commit of the base that GitHub's links to a deleted file name.
const BASE: &str = "9999999999999999999999999999999999999999";

/// A file as GitHub's list of a pull request's files has it. The links of a deleted file name the
/// base's commit, not the head.
fn listed_file(path: &str, status: &str, counts: [u64; 2], patch: Option<&str>) -> Value {
    let name = path.replace('/', "%2F");
    let commit = if status == "removed" { BASE } else { HEAD };
    let mut file = json!({
        "sha": BLOB, "filename": path, "status": status,
        "additions": counts[0], "deletions": counts[1], "changes": counts[0] + counts[1],
        "blob_url": format!("https://github.com/Acme/space-repo/blob/{commit}/{name}"),
        "contents_url": format!("https://api.github.com/repos/Acme/space-repo/contents/{name}?ref={commit}"),
    });
    if let Some(patch) = patch {
        file["patch"] = json!(patch);
    }
    file
}

fn edited(index: usize) -> Value {
    let path = format!("src/part-{index}.rs");
    listed_file(
        &path,
        "modified",
        [1, 1],
        Some("@@ -3 +3 @@ fn total()\n-old\n+new"),
    )
}

fn files_refused(code: CliErrorCode, message: &str) -> CliAnswer {
    CliAnswer::refused(FILES_SOURCE, code, format!("{FILES_SOURCE}: {message}"))
}

fn files_too_large() -> CliAnswer {
    let message = "the command wrote more than 2000000 bytes; its output was refused";
    files_refused(CliErrorCode::SourceFailed, message)
}

/// `gh pr diff` as it fails over GitHub's limit: the reason is on stderr, which nobody reads.
fn diff_exit(status: i32) -> CliAnswer {
    let message = format!("github-pr-diff: the command exited with status {status}");
    CliAnswer::refused(DIFF.source, CliErrorCode::SourceFailed, message)
}

fn files_path(count: usize, page: usize) -> String {
    format!("repos/acme/space-repo/pulls/42/files?per_page={count}&page={page}")
}

fn files_cursor(head: &str, index: usize) -> String {
    files_cursor_by(head, index, 0)
}

/// The cursor of a page whose head commit the file at `witness` told.
fn files_cursor_by(head: &str, index: usize, witness: usize) -> String {
    let whole = diff_cursor(head, 0).replacen("d1.", "f1.", 1);
    let hash = whole.strip_suffix("0000000").unwrap();
    format!("{hash}{index:04}{witness:03x}")
}

/// The cursor after nothing but deleted files, which name no head commit.
fn files_cursor_unknown(index: usize) -> String {
    files_cursor_by("", index, 0xfff)
}

fn deleted(index: usize) -> Value {
    let path = format!("src/part-{index}.rs");
    listed_file(&path, "removed", [0, 1], Some("@@ -1 +0,0 @@\n-old"))
}

/// `files` as GitHub lists them after a push.
fn pushed(files: Vec<Value>) -> Vec<Value> {
    let text = Value::from(files).to_string();
    serde_json::from_str(&text.replace(HEAD, &HEAD.replace('1', "3"))).unwrap()
}

fn unsent_url(path: &str) -> String {
    let place = Sha256::digest(path.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("https://github.com/acme/space-repo/pull/42/files#diff-{place}")
}

impl Fixture {
    /// Runs Diff with `own` as the answer of `gh pr diff` and `files` as those of the list of
    /// files, and gives the paths that list was asked for.
    async fn listed_diff(
        &self,
        cursor: Option<&str>,
        own: CliAnswer,
        files: impl IntoIterator<Item = CliAnswer>,
    ) -> ((Executed, Option<LoaderViewVerdict>), Vec<String>) {
        self.sources.files.lock().unwrap().extend(files);
        let order = self.pr_order(&SpaceId(SPACE.into()), DIFF);
        let result = self.pr_reply(&order, cursor, Some(own)).await;
        self.sources.files.lock().unwrap().clear();
        let asked = std::mem::take(&mut *self.sources.file_calls.lock().unwrap());
        (result, asked)
    }
}

fn assert_files_error(
    observation: &(Executed, Option<LoaderViewVerdict>),
    code: &str,
    message: &str,
) {
    let source = PrFill {
        source: FILES_SOURCE,
        ..DIFF
    };
    assert_pr_error(observation, source, code, message);
}

#[tokio::test]
async fn a_pull_request_within_the_limits_asks_for_no_list_of_files() {
    let fixture = Fixture::new();
    let small = diff_answer(&added_diff("file", "new"));
    let (result, asked) = fixture.listed_diff(None, small, []).await;
    assert_eq!(passed(&result).records.len(), 1);
    assert!(asked.is_empty());
    // Neither does a failure that isn't about the size.
    let (result, asked) = fixture.listed_diff(None, diff_exit(4), []).await;
    assert_pr_error(
        &result,
        DIFF,
        "auth_required",
        "gh isn't signed in to GitHub on this host: run gh auth login",
    );
    assert!(asked.is_empty());
}

#[tokio::test]
async fn a_pull_request_over_the_limits_shows_its_files_one_by_one() {
    let fixture = Fixture::new();
    let overflow = CliAnswer::refused(
        DIFF.source,
        CliErrorCode::SourceFailed,
        "github-pr-diff: the command wrote more than 2000000 bytes; its output was refused".into(),
    );
    let backoff = CliAnswer::refused(DIFF.source, CliErrorCode::RateLimited, "a backoff".into());
    for own in [diff_exit(1), overflow, backoff] {
        let patch = "@@ -1,2 +1,2 @@\n keep\n-old\n+new\n\\ No newline at end of file";
        let list = json!([
            listed_file("src/a \"b\".rs", "modified", [1, 1], Some(patch)),
            listed_file("gone.txt", "removed", [0, 1], Some("@@ -1 +0,0 @@\n-bye")),
        ]);
        let (result, asked) = fixture
            .listed_diff(None, own, [gh_json(FILES_SOURCE, &list)])
            .await;
        assert_eq!(asked, [files_path(50, 1)]);
        assert_eq!(
            passed(&result).records,
            [
                diff_record(
                    "src/a \"b\".rs",
                    "Modified",
                    &format!("{CHANGED}{patch}\n"),
                    false,
                    [1, 1]
                ),
                diff_record(
                    "gone.txt",
                    "Deleted",
                    &format!("index {BLOB}..{NO_BLOB}\n@@ -1 +0,0 @@\n-bye\n"),
                    false,
                    [0, 1]
                ),
            ]
        );
        assert_diff_offer(&result.0, None);
    }
}

#[tokio::test]
async fn a_file_without_a_patch_says_where_its_changes_are() {
    let fixture = Fixture::new();
    let mut moved = listed_file("new/été.md", "renamed", [0, 0], None);
    moved["previous_filename"] = json!("old/été.md");
    let mut empty = listed_file("src/empty.rs", "added", [0, 0], None);
    empty["sha"] = json!("e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
    let mut copy = listed_file("copy.rs", "copied", [1, 0], Some("@@ -0,0 +1 @@\n+x"));
    copy["previous_filename"] = json!("first.rs");
    let mut emptied = listed_file("emptied.sql", "modified", [0, 30_000], None);
    emptied["sha"] = empty["sha"].clone();
    let list = json!([
        listed_file("logo.png", "modified", [0, 0], None),
        emptied,
        listed_file("big.lock", "modified", [9000, 8000], None),
        listed_file("run.sh", "changed", [0, 0], None),
        moved,
        empty,
        copy,
    ]);
    let answers = [gh_json(FILES_SOURCE, &list)];
    let (result, _) = fixture.listed_diff(None, diff_exit(1), answers).await;
    let unsent = |path: &str, status: &str, counts: [u64; 2]| {
        let mut record = diff_record(path, status, "", false, counts);
        record["truncated"] = json!(true);
        record["url"] = json!(unsent_url(path));
        record
    };
    let mut renamed = unsent("new/été.md", "Renamed", [0, 0]);
    renamed["old_path"] = json!("old/été.md");
    let mut copied = diff_record(
        "copy.rs",
        "Copied",
        &format!("{CHANGED}@@ -0,0 +1 @@\n+x\n"),
        false,
        [1, 0],
    );
    copied["old_path"] = json!("first.rs");
    assert_eq!(
        passed(&result).records,
        [
            unsent("logo.png", "Modified", [0, 0]),
            unsent("emptied.sql", "Modified", [0, 30_000]),
            unsent("big.lock", "Modified", [9000, 8000]),
            unsent("run.sh", "Modified", [0, 0]),
            renamed,
            diff_record("src/empty.rs", "Added", "", false, [0, 0]),
            copied,
        ]
    );
}

#[tokio::test]
async fn a_long_list_of_files_comes_page_by_page() {
    let fixture = Fixture::new();
    let list = |range: std::ops::Range<usize>| {
        gh_json(FILES_SOURCE, &range.map(edited).collect::<Vec<_>>().into())
    };
    let (first, _) = fixture.listed_diff(None, diff_exit(1), [list(0..50)]).await;
    assert_eq!(passed(&first).records.len(), 50);
    let next = files_cursor(HEAD, 50);
    assert_diff_offer(&first.0, Some(&next));

    // A later page asks for no whole diff.
    let (second, asked) = fixture
        .listed_diff(Some(&next), CliAnswer::denied(), [list(50..53)])
        .await;
    assert_eq!(asked, [files_path(50, 2)]);
    assert!(second.0.calls.is_empty());
    assert_eq!(passed(&second).records[0]["path"], "src/part-50.rs");
    assert_diff_offer(&second.0, None);
    // A list of exactly 50 files ends with an empty page, once its first file says there was no push.
    let (end, asked) = fixture
        .listed_diff(
            Some(&next),
            CliAnswer::denied(),
            [list(50..50), list(0..10)],
        )
        .await;
    assert_eq!(asked, [files_path(50, 2), files_path(10, 1)]);
    assert!(passed(&end).records.is_empty());
    assert_diff_offer(&end.0, None);

    // A push in between, or a cursor nobody offered.
    let pushed = files_cursor(&HEAD.replace('1', "3"), 50);
    for (cursor, answers) in [
        (pushed.as_str(), vec![list(50..53)]),
        ("f1.00000000.0000000", vec![]),
        ("f1.00000000.3000000", vec![]),
        ("f1.00000000.0050fff", vec![list(50..53)]),
        ("f1.zz", vec![]),
    ] {
        let (result, _) = fixture
            .listed_diff(Some(cursor), CliAnswer::denied(), answers)
            .await;
        assert_files_error(&result, "source_failed", STALE_DIFF);
    }
    // The whole diff's own cursor doesn't go on in the list.
    let (result, asked) = fixture
        .listed_diff(Some("d1.00000000.0000001"), diff_exit(1), [])
        .await;
    assert!(asked.is_empty());
    assert_pr_error(&result, DIFF, "source_failed", NO_REASON);

    // GitHub's list ends at 3,000 files.
    let last = files_cursor(HEAD, 2950);
    let (result, asked) = fixture
        .listed_diff(Some(&last), CliAnswer::denied(), [list(2950..3000)])
        .await;
    assert_eq!(asked, [files_path(50, 60)]);
    let valid = result.0.valid();
    assert_eq!(valid.records.len(), 50);
    assert_diff_offer(&result.0, None);
    assert_eq!(
        valid.errors,
        [json!({"source": FILES_SOURCE, "code": "source_failed",
            "message": "GitHub lists at most 3,000 files of a pull request; any more aren't shown"})]
    );
}

#[tokio::test]
async fn deleted_files_dont_tell_the_head_commit() {
    let fixture = Fixture::new();
    let answer = |files: Vec<Value>| gh_json(FILES_SOURCE, &files.into());
    // Deleted files in front, and the rest edited.
    let list = |deletions: usize, range: std::ops::Range<usize>| {
        range
            .map(|index| {
                if index < deletions {
                    deleted(index)
                } else {
                    edited(index)
                }
            })
            .collect::<Vec<_>>()
    };
    let more = async |cursor: &str, answers: Vec<CliAnswer>| {
        fixture
            .listed_diff(Some(cursor), CliAnswer::denied(), answers)
            .await
    };

    // The first file of page 1 is deleted, then that of page 2.
    let (first, _) = fixture
        .listed_diff(None, diff_exit(1), [answer(list(1, 0..50))])
        .await;
    assert_eq!(passed(&first).records.len(), 50);
    let next = files_cursor_by(HEAD, 50, 1);
    assert_diff_offer(&first.0, Some(&next));
    let second = || vec![deleted(50), edited(51)];
    let (result, asked) = more(&next, vec![answer(second())]).await;
    assert_eq!(asked, [files_path(50, 2)]);
    assert_eq!(passed(&result).records[0]["status"], "Deleted");
    assert_eq!(passed(&result).records.len(), 2);
    // A push between them is noticed though both begin with one.
    let (result, _) = more(&next, vec![answer(pushed(second()))]).await;
    assert_files_error(&result, "source_failed", STALE_DIFF);

    // A later page of nothing else asks for the file that told the head commit.
    let gone = || answer((50..100).map(deleted).collect());
    let witness = list(1, 0..10);
    let (result, asked) = more(&next, vec![gone(), answer(witness.clone())]).await;
    assert_eq!(asked, [files_path(50, 2), files_path(10, 1)]);
    assert_eq!(passed(&result).records.len(), 50);
    assert_diff_offer(&result.0, Some(&files_cursor_by(HEAD, 100, 1)));
    // A push changed it, deleted it or took it off the list.
    for now in [pushed(witness), list(2, 0..10), vec![deleted(0)]] {
        let (result, _) = more(&next, vec![gone(), answer(now)]).await;
        assert_files_error(&result, "source_failed", STALE_DIFF);
    }

    // Nothing but deleted files so far: the first other one tells the head commit.
    let (first, asked) = fixture
        .listed_diff(None, diff_exit(1), [answer(list(50, 0..50))])
        .await;
    assert_eq!(asked, [files_path(50, 1)]);
    assert_eq!(passed(&first).records.len(), 50);
    let unknown = files_cursor_unknown(50);
    assert_diff_offer(&first.0, Some(&unknown));
    let (result, asked) = more(&unknown, vec![answer(list(53, 50..100))]).await;
    assert_eq!(asked, [files_path(50, 2)]);
    assert_eq!(passed(&result).records.len(), 50);
    assert_diff_offer(&result.0, Some(&files_cursor_by(HEAD, 100, 53)));
    let (result, asked) = more(&unknown, vec![gone()]).await;
    assert_eq!(asked, [files_path(50, 2)]);
    assert_diff_offer(&result.0, Some(&files_cursor_unknown(100)));
    // The list ends there, or a push made it shorter.
    let (result, asked) = more(&unknown, vec![answer(vec![]), answer(list(50, 40..50))]).await;
    assert_eq!(asked, [files_path(50, 2), files_path(10, 5)]);
    assert!(passed(&result).records.is_empty());
    let (result, _) = more(&unknown, vec![answer(vec![]), answer(list(50, 40..49))]).await;
    assert_files_error(&result, "source_failed", STALE_DIFF);
}

#[tokio::test]
async fn a_push_that_shortens_the_list_makes_the_next_page_stale() {
    let fixture = Fixture::new();
    let answer = |files: Vec<Value>| gh_json(FILES_SOURCE, &files.into());
    let next = files_cursor(HEAD, 50);
    let now = pushed((0..10).map(edited).collect());
    for first in [now, vec![]] {
        let (result, _) = fixture
            .listed_diff(
                Some(&next),
                CliAnswer::denied(),
                [answer(vec![]), answer(first)],
            )
            .await;
        assert_files_error(&result, "source_failed", STALE_DIFF);
    }
    // Why the file that tells couldn't be had is said, not taken for the end.
    let late = files_refused(CliErrorCode::SourceTimeout, "late");
    let (result, _) = fixture
        .listed_diff(Some(&next), CliAnswer::denied(), [answer(vec![]), late])
        .await;
    assert_files_error(&result, "source_timeout", "gh didn't answer in time");
}

#[tokio::test]
async fn files_that_are_large_together_come_in_smaller_pages() {
    let fixture = Fixture::new();
    let tens = |from: usize| {
        gh_json(
            FILES_SOURCE,
            &(from..from + 10).map(edited).collect::<Vec<_>>().into(),
        )
    };
    // The second run finds the large request backing off after the first one's refusal.
    let backoff = files_refused(CliErrorCode::RateLimited, "a backoff");
    for refused in [files_too_large(), backoff] {
        let (result, asked) = fixture
            .listed_diff(None, diff_exit(1), [refused, tens(0)])
            .await;
        assert_eq!(asked, [files_path(50, 1), files_path(10, 1)]);
        assert_eq!(passed(&result).records.len(), 10);
        assert_diff_offer(&result.0, Some(&files_cursor(HEAD, 10)));
    }
    // From there a page of 50 has its first ten files left out, and one of ten starts there.
    let from = files_cursor(HEAD, 10);
    let all = gh_json(
        FILES_SOURCE,
        &(0..50).map(edited).collect::<Vec<_>>().into(),
    );
    let (result, asked) = fixture
        .listed_diff(Some(&from), CliAnswer::denied(), [all])
        .await;
    assert_eq!(asked, [files_path(50, 1)]);
    assert_eq!(passed(&result).records.len(), 40);
    assert_eq!(passed(&result).records[0]["path"], "src/part-10.rs");
    assert_diff_offer(&result.0, Some(&files_cursor(HEAD, 50)));
    let (_, asked) = fixture
        .listed_diff(
            Some(&from),
            CliAnswer::denied(),
            [files_too_large(), tens(10)],
        )
        .await;
    assert_eq!(asked, [files_path(50, 1), files_path(10, 2)]);
    let (result, _) = fixture
        .listed_diff(None, diff_exit(1), [files_too_large(), files_too_large()])
        .await;
    let message = "the changes are too large to load at once";
    assert_files_error(&result, "source_failed", message);

    // What fits in GitHub's answer can still be too much for one of the panel's pages.
    let big = |index: usize| {
        let patch = format!("@@ -0,0 +1 @@\n+{}", "x".repeat(250_000));
        listed_file(&format!("big-{index}"), "added", [1, 0], Some(&patch))
    };
    let list = json!((0..6).map(big).collect::<Vec<_>>());
    let (result, _) = fixture
        .listed_diff(None, diff_exit(1), [gh_json(FILES_SOURCE, &list)])
        .await;
    let records = &passed(&result).records;
    assert_eq!(records.len(), 4);
    assert!(records.iter().all(|record| record["truncated"] == true));
    assert_diff_offer(&result.0, Some(&files_cursor(HEAD, 4)));
    let (result, asked) = fixture
        .listed_diff(
            Some(&files_cursor(HEAD, 4)),
            CliAnswer::denied(),
            [gh_json(FILES_SOURCE, &list)],
        )
        .await;
    assert_eq!(asked, [files_path(50, 1)]);
    assert_eq!(passed(&result).records.len(), 2);
    assert_diff_offer(&result.0, None);
}

#[tokio::test]
async fn threads_are_on_the_listed_files() {
    let fixture = Fixture::new();
    let nodes = || {
        vec![
            thread(1, "src/part-1.rs", 3, "Why?"),
            thread(2, "elsewhere.rs", 3, "And here?"),
        ]
    };
    let run = async |count: usize| {
        let list = Value::from((0..count).map(edited).collect::<Vec<_>>());
        let answers = [gh_json(FILES_SOURCE, &list)];
        fixture
            .sources
            .reviews
            .lock()
            .unwrap()
            .push_back(threads_answer(2, nodes()));
        fixture.listed_diff(None, diff_exit(1), answers).await.0
    };
    // The whole list says that a thread's file isn't in the diff; the first page of several can't.
    for (count, records) in [(3, 4), (50, 50)] {
        let result = run(count).await;
        let valid = passed(&result);
        assert_eq!(valid.records.len(), records);
        assert_eq!(valid.records[1]["threads"]["total"], 1);
        assert_eq!(
            valid.records[0]["threads"]["all"],
            json!({"total": 2, "loaded": 2})
        );
        assert_eq!(
            valid.records.iter().any(|r| r["path"] == "elsewhere.rs"),
            count == 3
        );
    }
}

const NO_LIST: &str = "gh couldn't get the pull request's changes. To see why, run on this host: gh api repos/acme/space-repo/pulls/42/files";
const NO_REASON: &str = "gh couldn't get the pull request's changes. To see why, run on this host: gh pr diff 42 --repo github.com/acme/space-repo";

#[tokio::test]
async fn a_diff_that_cant_be_had_says_why() {
    let fixture = Fixture::new();
    let exit = |text: &str| {
        let message = format!("the command exited with status {text}");
        files_refused(CliErrorCode::SourceFailed, &message)
    };
    let backoff = || files_refused(CliErrorCode::RateLimited, "a backoff");
    for (answers, code, message) in [
        (
            vec![exit("1 (HTTP 404)")],
            "source_failed",
            "GitHub has no such pull request, or gh's account on this host can't see it",
        ),
        // The request for 50 files is waiting, the one for ten says why.
        (
            vec![backoff(), exit("1 (HTTP 404)")],
            "source_failed",
            "GitHub has no such pull request, or gh's account on this host can't see it",
        ),
        (
            vec![exit("4")],
            "auth_required",
            "gh isn't signed in to GitHub on this host: run gh auth login",
        ),
        (
            vec![exit("1 (HTTP 401)")],
            "auth_required",
            "GitHub no longer accepts gh's sign-in on this host: run gh auth login",
        ),
        (
            vec![exit("1 (HTTP 403)")],
            "source_failed",
            "GitHub refused: its rate limit is used up for now, or gh's account on this host has no access",
        ),
        (
            vec![exit("1 (HTTP 429)")],
            "rate_limited",
            "GitHub's rate limit is used up for now",
        ),
        (
            vec![exit("1 (HTTP 502)")],
            "source_failed",
            "GitHub had a problem (HTTP 502); try again later",
        ),
        (vec![exit("1")], "source_failed", NO_LIST),
        (
            vec![backoff(), backoff()],
            "rate_limited",
            "gh is waiting out its backoff",
        ),
        (
            vec![files_refused(CliErrorCode::SourceTimeout, "late")],
            "source_timeout",
            "gh didn't answer in time",
        ),
        (
            vec![gh_json(FILES_SOURCE, &json!({"message": "no list"}))],
            "source_failed",
            "gh api returned an unusable list of files.",
        ),
        (
            vec![gh_json(FILES_SOURCE, &json!([{"filename": "a"}]))],
            "source_failed",
            "gh api returned an unusable list of files.",
        ),
    ] {
        let (result, _) = fixture.listed_diff(None, diff_exit(1), answers).await;
        assert_files_error(&result, code, message);
    }
    // Without its approval the run says so, which leads to the review of the sources.
    let (result, _) = fixture
        .listed_diff(None, diff_exit(1), [CliAnswer::denied()])
        .await;
    assert_failure(&result.0, RunErrorCode::NotApproved);
}

#[tokio::test]
async fn the_real_runner_hands_on_the_status_and_no_words() {
    let mut fixture = Fixture::new();
    let refused = r#"{"message":"Not Found: g3-private","documentation_url":"https://docs.github.com/rest","status":"404"}"#;
    let result = fixture.pr_processes(DIFF, ("", 1), (refused, 1)).await;
    assert_files_error(
        &result,
        "source_failed",
        "GitHub has no such pull request, or gh's account on this host can't see it",
    );
    assert!(!result.0.envelope().to_string().contains("g3-private"));
}

#[test]
fn the_files_slot_takes_only_the_list_of_one_pull_requests_files() {
    let settings = parse_host_settings(&readme_settings()).unwrap();
    let entry = settings.entry(FILES_SOURCE).unwrap();
    let resolves = |path: &str| {
        entry
            .resolve(Some(&json!({ "path": path }).to_string()))
            .is_ok()
    };
    for path in [files_path(50, 1), files_path(10, 300)] {
        assert!(resolves(&path), "{path}");
    }
    for path in [
        "repos/acme/space-repo/pulls/42/files",
        "repos/acme/space-repo/pulls/42/files?per_page=100&page=1",
        "repos/acme/space-repo/pulls/42/files?per_page=50&page=0",
        "repos/acme/space-repo/pulls/42/files?per_page=50&page=1&x=y",
        "repos/acme/../pulls/42/files?per_page=50&page=1",
        "repos/acme/space-repo/pulls/42/merge",
        "repos/acme/space-repo/contents/x?per_page=50&page=1",
        "/repos/acme/space-repo/pulls/42/files?per_page=50&page=1",
        "-X",
    ] {
        assert!(!resolves(path), "{path}");
    }
}

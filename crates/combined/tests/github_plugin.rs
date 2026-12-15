#![cfg(feature = "test-support")]
//! The shipped GitHub plugin through the real store, loader engine and result checks.
//! The CLI answers are scripted: nothing here runs `gh`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use combined::adapters::fs::{host_trust::FsHostTrust, project_dirs::FsProjectDirs};
use combined::adapters::loader::{LoaderLimits, QuickJsLoaderEngine};
use combined::core::{
    check_plugin, check_plugin_kinds, check_result, check_value, creation_approval,
    finish_scheduled_run, format_rfc3339_ms, kind_descriptor, panel_descriptor, resolve,
    resolve_panel_kinds, resolve_params, ExecutionManifest, KindIndex, LockInput, ManifestRead,
    PagingMode, PanelKinds, ParamLevel, ParamResolution, Problem, ProblemCode, RecordTypeRegistry,
    Resolved, ResultOutcome, RunDescriptor, RunFailure, RunReport, SettingsInput, SourceBroker,
    SourceParts, TrustView, ValidResult, RECORD_MAX_BYTES, RESULT_MAX_BYTES,
};
use combined::model::{
    check_loader_files, parse_host_settings, parse_plugin_lock, parse_plugin_manifest,
    parse_space_settings, plugin_hash, ArgWord, EntryState, Origin, OutputFormat, ParamKind,
    PluginInstall, PluginManifest, PluginRef, RefreshPolicy, Scope, SelectionContext, Slot,
    SourceMode, SpaceId, TrustFile, ValueApproval,
};
use combined::ports::{
    CliAnswer, CliCall, CliErrorCode, CliSources, CliValue, HostTrust, HostTrustSnapshot,
    LoaderEngine, LoaderEvents, LoaderOutput, LoaderRequest, LoaderRun, PageContext, RunErrorCode,
    SourceCatalog, TraceOutcome, WallClock,
};
use combined::testing::{FakeSourceRunner, FixedSettings, NoMcpRunner, ShortTempDir};
use combined::wiring::clock::MonotonicClock;
use serde_json::{json, Value};

const NOW: u64 = 1_800_000_000_000;
const SPACE: &str = "/work/space";
const DETAIL_PANEL: &str = "issue-detail";
const DETAIL_SOURCE: &str = "github-issue-detail";
const DETAIL_TYPE: &str = "combine/issue_detail@1";
const DETAIL_FIELDS: &str = "number,title,state,assignees,labels,updatedAt,url,body,comments";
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
    assert_eq!(settings.entries().len(), 15);
    found.insert(DETAIL_SOURCE.to_owned());
    assert_eq!(
        found,
        manifest(&plugin_files())
            .capabilities
            .into_iter()
            .collect::<BTreeSet<_>>()
    );
    assert_detail_entry(settings.entry(DETAIL_SOURCE).unwrap());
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
    assert_eq!(manifest.release.to_string(), "2.1.0");
    assert!(manifest.kinds.is_empty());
    assert_eq!(
        manifest
            .panels
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["action-runs", DETAIL_PANEL, "issues", "pull-requests"]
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
            "issue-detail.js",
            "issues.js",
            "pull-requests.js"
        ]
    );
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
            ("2.1.0", &"0".repeat(64), false),
            ("2.1.0", installed.install.hash.as_str(), true),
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
}

impl CliSources for Scripted {
    fn run(&self, call: CliCall) -> CliAnswer {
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

struct Fixture {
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
            LoaderLimits::default(),
            Arc::new(FixedClock),
            sources.clone(),
        );
        Self {
            store,
            kinds: KindIndex::new(),
            sources,
            engine,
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
                    page,
                    source: plugin.loaders[&panel.loader].to_string(),
                    params,
                    selection,
                    allowed_cli: Some(plugin.manifest.capabilities.clone()),
                    mcp_access: combined::ports::McpAccess::Denied,
                    events: LoaderEvents::default(),
                    may_stream: false,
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
    assert_eq!(new_install.release.to_string(), "2.1.0");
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
        expected.capabilities.retain(|label| label != DETAIL_SOURCE);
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
                "comments": [detail_comment("octocat", DETAIL_UPDATED, DETAIL_BODY)]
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

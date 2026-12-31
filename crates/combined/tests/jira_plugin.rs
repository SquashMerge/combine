#![cfg(feature = "test-support")]
//! The first-party jira plugin in `plugins/jira/`: the daemon's own manifest checks and its
//! plugin store accept the shipped folder; the panel fills the shared `combine@1/issue-list`
//! kind that GitHub's Issues fills; its loader, run by the real loader engine over a scripted
//! `ctx.cli.run`, builds the exact JQL for every assignee form, refuses parameters it can't
//! quote before anything runs, pages by growing snapshots, and returns `combine/issue@1`
//! records the daemon's result checks accept, within the caps; acli failures become the loader
//! contract's errors; and the allowlist entry in the plugin's README parses as host settings,
//! matches the manifest, and admits exactly the queries the loader builds. Nothing here runs
//! `acli`. The acli output below is synthetic, shaped like `acli jira workitem search --json`'s
//! (1.3.17 and 1.3.42 alike).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use combined::adapters::fs::host_trust::FsHostTrust;
use combined::adapters::loader::{LoaderLimits, QuickJsLoaderEngine};
use combined::core::{
    check_plugin, check_plugin_kinds, check_value, finish_scheduled_run, kind_descriptor, resolve,
    resolve_panel_kinds, resolve_params, KindIndex, KindRegistry, LockInput, ManifestRead,
    PagingMode, PanelKinds, ParamLevel, Problem, ProblemCode, RecordTypeRegistry, Resolved,
    ResultOutcome, RunFailure, RunReport, SettingsInput, SourceBroker, SourceParts, ValidResult,
    RECORD_MAX_BYTES, RESULT_MAX_BYTES, TABLE_RECORDS_MAX,
};
use combined::model::{
    check_loader_files, parse_host_settings, parse_plugin_lock, parse_plugin_manifest,
    parse_space_settings, plugin_hash, valid_plugin_path, ArgWord, Checkout, CliEntry, EntryState,
    KindId, NotFoundExit, OutputFormat, ParamKind, ParamProperty, PluginInstall, PluginManifest,
    PluginRef, RefreshPolicy, Release, Scope, SelectionContext, Slot, SlotPattern, SpaceId,
    TrustFile, PLUGIN_BYTES_MAX, PLUGIN_FILES_MAX, PLUGIN_FILE_MAX_BYTES,
};
use combined::ports::{
    CliAnswer, CliCall, CliErrorCode, CliSources, CliValue, CommandEnd, CommandFailure, DirRefusal,
    HostTrust, HostTrustSnapshot, LoaderEngine, LoaderEvents, LoaderOutput, LoaderRequest,
    LoaderRun, PageContext, ProjectDirs, RunErrorCode, SourceCatalog, TraceOutcome, WallClock,
};
use combined::testing::{
    approve_all, FakeMonotonic, FakeSourceRunner, FakeWallClock, FixedSettings, NoMcpRunner,
    ShortTempDir,
};
use serde_json::{json, Value};

const NOW: u64 = 1_800_000_000_000;
const LABEL: &str = "jira-issues";
const PANEL: &str = "issue-list";
const DETAIL: &str = "issue-detail";
const DETAIL_LOADER: &str = "issue-detail.js";
const LOOKUP: &str = "jira-issue-detail";
const SIGN_IN: &str = "jira-auth-status";
const PR_READ: &str = "jira-pr-view";
const LOADER: &str = "issue-list.js";
const SPACE: &str = "/work/space";
const PAGE_PARAMS: [(&str, Option<&str>); 3] = [
    ("page_size", None),
    ("jira_page_size", Some("jira.page_size")),
    ("shared_page_size", Some("paging.page_size")),
];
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
    check_plugin_kinds(&manifest, &refs).expect("phase 4 accepts the kind");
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
    assert_eq!(
        names,
        [
            "README.md",
            "issue-detail.js",
            "issue-list.js",
            "plugin.json",
            "sources.json",
        ]
    );

    let manifest = manifest();
    assert_eq!(manifest.name, "jira");
    assert_eq!(manifest.release, Release::parse("2.2.0").unwrap());
    assert_eq!(manifest.capabilities, [SIGN_IN, LOOKUP, LABEL, PR_READ]);
    let types: Vec<&str> = manifest.panels.keys().map(String::as_str).collect();
    assert_eq!(types, [DETAIL, PANEL]);
    let panel = &manifest.panels[PANEL];
    assert_eq!(panel.title, "Open issues");
    assert_eq!(
        panel.kind.as_ref().unwrap().to_string(),
        "combine@1/issue-list"
    );
    assert!(panel.produces.is_none());
    assert!(panel.columns.is_none());
    assert!(panel.paging.is_none());
    assert!(panel.reads.is_none());
    assert_eq!(panel.loader, LOADER);
    assert_eq!(panel.refresh, RefreshPolicy::Interval { secs: 60 });
    let required: Vec<&str> = panel.params.required.iter().map(String::as_str).collect();
    assert_eq!(required, ["project", "site"]);
    let names: Vec<&str> = panel.params.properties.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "assignee",
            "jira_page_size",
            "page_size",
            "project",
            "shared_page_size",
            "site"
        ]
    );
    for (name, setting) in [
        ("assignee", "jira.assignee"),
        ("project", "jira.project"),
        ("site", "jira.site"),
    ] {
        let prop = param(&manifest, name);
        assert_eq!(prop.setting.as_deref(), Some(setting), "{name}");
        assert!(prop.default.is_none(), "{name}");
    }
    for (name, binding) in PAGE_PARAMS {
        let prop = param(&manifest, name);
        assert_eq!(prop.kind, ParamKind::Integer, "{name}");
        assert_eq!(prop.setting.as_deref(), binding, "{name}");
        assert_eq!(prop.minimum.as_ref().unwrap().as_u64(), Some(1), "{name}");
        assert_eq!(prop.maximum.as_ref().unwrap().as_u64(), Some(200), "{name}");
        assert!(prop.default.is_none(), "{name}");
    }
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
    let loader = file_text(LOADER);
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
        release: Release::parse("2.2.0").unwrap(),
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
    assert_eq!(loaders, [DETAIL_LOADER, LOADER]);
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
    /// The calls made since the last time, with their slots decoded.
    fn take_calls(&self) -> Vec<(String, Option<Value>)> {
        std::mem::take(&mut *self.calls.lock().unwrap_or_else(PoisonError::into_inner))
            .into_iter()
            .map(|call| {
                let args = call
                    .args
                    .as_deref()
                    .map(|a| serde_json::from_str(a).unwrap());
                (call.label, args)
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

/// The shipped folder installed in a host store, as the daemon loads it.
fn install() -> HostTrustSnapshot {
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
        release: Release::parse("2.2.0").unwrap(),
        hash,
        at_ms: 1,
    };
    let trust_file = TrustFile::empty().with_install(install).unwrap();
    fs::write(config.path().join("trust.json"), trust_file.encode()).unwrap();
    FsHostTrust::unwatched_checked(
        config.path(),
        Arc::new(|_: &str| {}),
        combined::wiring::loader::build_view_check(),
    )
    .current()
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
            RunReport::Failed(failure) => panic!("the run failed: {failure:?}"),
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
        let sources = Arc::new(Scripted::default());
        Self::over(sources.clone(), sources)
    }

    /// A fixture whose loaders call `cli`. `sources` is the script the tests answer from; it
    /// stays empty when `cli` is something else.
    fn over(sources: Arc<Scripted>, cli: Arc<dyn CliSources>) -> Self {
        let engine = QuickJsLoaderEngine::start_with_sources(
            LoaderLimits::default(),
            Arc::new(FixedClock),
            cli,
        );
        Self {
            store: install(),
            kinds: KindIndex::new(),
            sources,
            engine,
        }
    }

    fn resolve_ref(&self, reference: &str) -> Result<(Resolved<'_>, PanelKinds), Problem> {
        let reference = PluginRef::parse(reference).unwrap();
        let plugins = &self.store.plugins;
        let lock = LockInput::Missing;
        let resolved = resolve(&reference, SPACE, plugins, &lock).map_err(|problem| problem.1)?;
        let kinds = resolve_panel_kinds(&resolved, SPACE, plugins, &lock, &self.kinds)?;
        Ok((resolved, kinds))
    }

    fn resolve(&self) -> Result<(Resolved<'_>, PanelKinds), Problem> {
        self.resolve_ref(&format!("jira@2/{PANEL}"))
    }

    /// The normal installed panel route. An input problem stops the run before engine dispatch.
    async fn run_resolved(
        &self,
        params: Value,
        settings: Option<&str>,
        cursor: Option<&str>,
        answer: CliAnswer,
    ) -> Result<Executed, Problem> {
        let (resolved, kinds) = self.resolve()?;
        let params = resolved_params(&resolved, params, settings)?.json;
        Ok(self
            .execute(&resolved, &kinds, params, cursor, answer)
            .await)
    }

    /// The same installed code and descriptor, without the normal parameter resolver.
    async fn run_raw(&self, params: Value, cursor: Option<&str>, answer: CliAnswer) -> Executed {
        let (resolved, kinds) = self.resolve().unwrap();
        self.execute(&resolved, &kinds, params.to_string(), cursor, answer)
            .await
    }

    async fn execute(
        &self,
        resolved: &Resolved<'_>,
        kinds: &PanelKinds,
        params: String,
        cursor: Option<&str>,
        answer: CliAnswer,
    ) -> Executed {
        let plugin = &resolved.plugin;
        let kind = kinds.filled.as_deref().expect("the panel fills a kind");
        let descriptor = kind_descriptor(&plugin.manifest.name, kind);
        assert!(kind.paging().is_some());
        *self.sources.answers.lock().unwrap() = VecDeque::from([answer]);
        let run = self
            .engine
            .run_in(
                SpaceId(SPACE.to_owned()),
                LoaderRequest {
                    checkout: None,
                    page: Some(PageContext {
                        cursor: cursor.map(str::to_owned),
                    }),
                    source: plugin.loaders[&resolved.panel_type.loader].to_string(),
                    params,
                    selection: None,
                    allowed_cli: Some(plugin.manifest.capabilities.clone()),
                    mcp_access: combined::ports::McpAccess::Denied,
                    events: LoaderEvents::default(),
                    stream_mode: combined::ports::StreamMode::Off,
                    time_limit_secs: combined::model::TIME_LIMIT_DEFAULT_SECS,
                    record_schema: Some(kind.record_schema()),
                },
            )
            .await
            .expect("the engine answers");
        let registry = RecordTypeRegistry::shipped().expect("the shipped schemas load");
        let report = finish_scheduled_run(registry, &descriptor, Some(kind), &run);
        Executed {
            run,
            report,
            calls: self.sources.take_calls(),
        }
    }
}

fn resolved_params(
    resolved: &Resolved<'_>,
    params: Value,
    settings: Option<&str>,
) -> Result<combined::core::ParamResolution, Problem> {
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

/// What a scheduled run came to with `params` over the raw loader, as the daemon checks it,
/// and the calls the loader made. The first page, without the parameter resolver.
async fn run_panel(params: Value, answer: CliAnswer) -> (RunReport, Vec<(String, Option<Value>)>) {
    let result = Fixture::new().run_raw(params, None, answer).await;
    (result.report, result.calls)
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
            "labels": [],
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

fn jira_ref(key: &str) -> Value {
    json!({"backend": "jira", "site": SITE, "scope": "PROJ", "id": key})
}

fn three_work_items() -> Value {
    let mut first = work_item(
        10_101,
        "PROJ-101",
        "Task",
        ("Selected for Development", "new"),
        Some("High"),
        Some(person("5b10a2844c20165700ede21f", "Ada Example")),
    );
    first["fields"]["labels"] = json!(["backend", "ui"]);
    json!([
        first,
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
    ])
}

#[tokio::test]
async fn the_loader_makes_issue_records_from_acli_workitem_search() {
    let (report, calls) = run_panel(params("PROJ", None), acli_json(&three_work_items())).await;
    assert_eq!(
        calls,
        [(
            LABEL.to_owned(),
            Some(json!({"jql": format!("project = \"PROJ\" AND {TAIL}"), "limit": 20}))
        )]
    );
    let valid = valid_of(report);
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    assert_eq!(
        valid.records,
        [
            json!({
                "ref": jira_ref("PROJ-101"), "title": "Synthetic work item PROJ-101",
                "state": "Open", "native_state": "Selected for Development",
                "url": "https://acme.atlassian.net/browse/PROJ-101",
                "assignees": ["Ada Example"], "labels": ["backend", "ui"],
                "priority": "High", "native_priority": "High",
                "ext": {"jira": {"issue_type": "Task"}}
            }),
            json!({
                "ref": jira_ref("PROJ-102"), "title": "Synthetic work item PROJ-102",
                "state": "InProgress", "native_state": "In Progress",
                "url": "https://acme.atlassian.net/browse/PROJ-102",
                "assignees": [], "labels": [],
                "priority": "Medium", "native_priority": "Medium",
                "ext": {"jira": {"issue_type": "Bug"}}
            }),
            json!({
                "ref": jira_ref("PROJ-103"), "title": "Synthetic work item PROJ-103",
                "state": "InProgress", "native_state": "In Review",
                "url": "https://acme.atlassian.net/browse/PROJ-103",
                "assignees": ["Grace Sample"], "labels": [], "priority": "None",
                "ext": {"jira": {"issue_type": "Story"}}
            }),
        ]
    );
    assert_eq!(
        valid.page,
        Some(json!({"next_cursor": null, "truncated": false}))
    );
    assert_eq!(
        valid.as_of, "2027-01-15T07:59:59.000Z",
        "the fetch time of acli's output"
    );
}

/// A work item for PROJ-1 with `edit` applied.
fn edited(edit: impl FnOnce(&mut Value)) -> Value {
    let mut item = work_item(
        1,
        "PROJ-1",
        "Task",
        ("Open", "new"),
        Some("High"),
        Some(person("5b10a2844c20165700ede21f", "Ada Example")),
    );
    edit(&mut item);
    item
}

fn assert_list_error(result: &Executed, code: &str) -> String {
    let envelope = result.envelope();
    let message = envelope["errors"][0]["message"].as_str().unwrap();
    assert_eq!(
        envelope,
        json!({
            "type": "combine/issue@1",
            "records": [],
            "page": {"next_cursor": null, "truncated": false},
            "errors": [{"source": LABEL, "code": code, "message": message}]
        })
    );
    let valid = result.valid();
    assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors);
    assert!(valid.records.is_empty());
    assert_eq!(
        valid.page,
        Some(json!({"next_cursor": null, "truncated": false}))
    );
    message.to_owned()
}

fn assert_page(result: &Executed, next: Option<&str>, truncated: bool) {
    let expected = json!({"next_cursor": next, "truncated": truncated});
    let envelope = result.envelope();
    assert_eq!(envelope["type"], "combine/issue@1");
    assert_eq!(envelope["page"], expected);
    assert_eq!(result.valid().page.as_ref(), Some(&expected));
}

fn assert_failure(result: &Executed, code: RunErrorCode) -> &RunFailure {
    let RunReport::Failed(failure) = &result.report else {
        panic!("expected {code:?}, got {:?}", result.report);
    };
    assert_eq!(failure.code, code, "{failure:?}");
    failure
}

async fn first_page(fixture: &Fixture, items: Value) -> Executed {
    fixture
        .run_resolved(params("PROJ", None), None, None, acli_json(&items))
        .await
        .unwrap()
}

/// A work item the kind can't take refuses the whole snapshot, whatever the others are, and
/// no message echoes a value.
#[tokio::test]
async fn malformed_work_items_refuse_the_whole_snapshot() {
    let fixture = Fixture::new();
    let long_key = format!("PROJ-{}", "9".repeat(17));
    let cases: Vec<(&str, Value)> = vec![
        ("a null item", Value::Null),
        ("a number item", json!(7)),
        ("a string item", json!("PROJ-1")),
        ("an array item", json!([])),
        (
            "no fields",
            edited(|i| {
                i.as_object_mut().unwrap().remove("fields");
            }),
        ),
        ("null fields", edited(|i| i["fields"] = Value::Null)),
        ("array fields", edited(|i| i["fields"] = json!([]))),
        (
            "no key",
            edited(|i| {
                i.as_object_mut().unwrap().remove("key");
            }),
        ),
        ("a null key", edited(|i| i["key"] = Value::Null)),
        ("an empty key", edited(|i| i["key"] = json!(""))),
        ("a number key", edited(|i| i["key"] = json!(1))),
        (
            "another project's key",
            edited(|i| i["key"] = json!("OPS-1")),
        ),
        ("a lower-case key", edited(|i| i["key"] = json!("proj-1"))),
        ("a zero number", edited(|i| i["key"] = json!("PROJ-0"))),
        ("a padded number", edited(|i| i["key"] = json!("PROJ-01"))),
        ("a trailing letter", edited(|i| i["key"] = json!("PROJ-1x"))),
        ("no number", edited(|i| i["key"] = json!("PROJ-"))),
        ("a 17-digit number", edited(|i| i["key"] = json!(long_key))),
        (
            "a null summary",
            edited(|i| i["fields"]["summary"] = Value::Null),
        ),
        (
            "a number summary",
            edited(|i| i["fields"]["summary"] = json!(7)),
        ),
        (
            "no status",
            edited(|i| {
                i["fields"].as_object_mut().unwrap().remove("status");
            }),
        ),
        (
            "a string status",
            edited(|i| i["fields"]["status"] = json!("Open")),
        ),
        (
            "no category",
            edited(|i| {
                i["fields"]["status"]
                    .as_object_mut()
                    .unwrap()
                    .remove("statusCategory");
            }),
        ),
        (
            "a null category",
            edited(|i| i["fields"]["status"]["statusCategory"] = Value::Null),
        ),
        (
            "no category key",
            edited(|i| {
                i["fields"]["status"]["statusCategory"]
                    .as_object_mut()
                    .unwrap()
                    .remove("key");
            }),
        ),
        (
            "category undefined",
            edited(|i| i["fields"]["status"]["statusCategory"]["key"] = json!("undefined")),
        ),
        (
            "category NEW",
            edited(|i| i["fields"]["status"]["statusCategory"]["key"] = json!("NEW")),
        ),
        (
            "category 4",
            edited(|i| i["fields"]["status"]["statusCategory"]["key"] = json!(4)),
        ),
        (
            "a null category key",
            edited(|i| i["fields"]["status"]["statusCategory"]["key"] = Value::Null),
        ),
        (
            "no status name",
            edited(|i| {
                i["fields"]["status"]
                    .as_object_mut()
                    .unwrap()
                    .remove("name");
            }),
        ),
        (
            "an empty status name",
            edited(|i| i["fields"]["status"]["name"] = json!("")),
        ),
        (
            "a number status name",
            edited(|i| i["fields"]["status"]["name"] = json!(7)),
        ),
        (
            "a string priority",
            edited(|i| i["fields"]["priority"] = json!("High")),
        ),
        (
            "an array priority",
            edited(|i| i["fields"]["priority"] = json!([])),
        ),
        (
            "a number priority name",
            edited(|i| i["fields"]["priority"] = json!({"name": 3})),
        ),
        (
            "a number issue type",
            edited(|i| i["fields"]["issuetype"] = json!(7)),
        ),
        (
            "a number issue type name",
            edited(|i| i["fields"]["issuetype"]["name"] = json!(7)),
        ),
        (
            "a string assignee",
            edited(|i| i["fields"]["assignee"] = json!("Ada")),
        ),
        (
            "a number display name",
            edited(|i| i["fields"]["assignee"]["displayName"] = json!(7)),
        ),
        (
            "string labels",
            edited(|i| i["fields"]["labels"] = json!("backend")),
        ),
        (
            "object labels",
            edited(|i| i["fields"]["labels"] = json!({})),
        ),
        (
            "a number label",
            edited(|i| i["fields"]["labels"] = json!(["a", 7])),
        ),
        (
            "an object label",
            edited(|i| i["fields"]["labels"] = json!([{}])),
        ),
        (
            "a bad label past the cap",
            edited(|i| {
                let mut labels: Vec<Value> = (0..20).map(|n| json!(format!("l{n}"))).collect();
                labels.push(json!(7));
                i["fields"]["labels"] = json!(labels);
            }),
        ),
    ];
    for (what, item) in cases {
        let result = first_page(&fixture, json!([edited(|_| {}), item])).await;
        let message = assert_list_error(&result, "source_failed");
        assert!(
            message.starts_with("acli returned an invalid work item: "),
            "{what}: {message}"
        );
        assert!(!message.contains("do not stringify"), "{what}: {message}");
    }

    // Absent or null optional fields take their defaults.
    let bare = edited(|i| {
        let fields = i["fields"].as_object_mut().unwrap();
        for name in ["assignee", "labels", "priority", "issuetype"] {
            fields.remove(name);
        }
    });
    let nulls = edited(|i| {
        i["fields"]["priority"] = Value::Null;
        i["fields"]["issuetype"] = Value::Null;
        i["fields"]["labels"] = Value::Null;
        i["fields"]["assignee"] = json!({"displayName": null});
    });
    for item in [bare, nulls] {
        let result = first_page(&fixture, json!([item])).await;
        assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
        assert_eq!(
            result.valid().records,
            [json!({
                "ref": jira_ref("PROJ-1"), "title": "Synthetic work item PROJ-1",
                "state": "Open", "native_state": "Open",
                "url": "https://acme.atlassian.net/browse/PROJ-1",
                "assignees": [], "labels": [], "priority": "None"
            })]
        );
    }

    // Null and empty labels are skipped; a duplicate key is the registry's refusal.
    let skipped = edited(|i| i["fields"]["labels"] = json!([null, "", "ui"]));
    let result = first_page(&fixture, json!([skipped.clone()])).await;
    assert_eq!(result.valid().records[0]["labels"], json!(["ui"]));
    let duplicate = first_page(&fixture, json!([skipped.clone(), skipped])).await;
    assert_failure(&duplicate, RunErrorCode::InvalidOutput);
}

#[tokio::test]
async fn work_items_map_status_category_priority_and_issue_type() {
    let fixture = Fixture::new();
    let mut items = Vec::new();
    let mut expected = Vec::new();
    for (n, (category, state)) in [
        ("new", "Open"),
        ("indeterminate", "InProgress"),
        ("done", "Closed"),
    ]
    .into_iter()
    .enumerate()
    {
        items.push(edited(|i| {
            i["key"] = json!(format!("PROJ-{}", n + 1));
            i["fields"]["status"]["statusCategory"]["key"] = json!(category);
        }));
        expected.push(state);
    }
    let result = first_page(&fixture, json!(items)).await;
    let states: Vec<&str> = result
        .valid()
        .records
        .iter()
        .map(|r| r["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, expected);

    let priorities = [
        ("Highest", "Urgent"),
        ("Blocker", "Urgent"),
        ("hIgHeSt", "Urgent"),
        ("High", "High"),
        ("Critical", "High"),
        ("Medium", "Medium"),
        ("Major", "Medium"),
        ("Low", "Low"),
        ("Minor", "Low"),
        ("Lowest", "Low"),
        ("Trivial", "Low"),
        ("P1", "None"),
        ("constructor", "None"),
        ("High priority", "None"),
    ];
    let items: Vec<Value> = priorities
        .iter()
        .enumerate()
        .map(|(n, (name, _))| {
            edited(|i| {
                i["key"] = json!(format!("PROJ-{}", n + 1));
                i["fields"]["priority"]["name"] = json!(name);
            })
        })
        .collect();
    let result = first_page(&fixture, json!(items)).await;
    for (record, (name, mapped)) in result.valid().records.iter().zip(priorities) {
        assert_eq!(record["priority"], mapped, "{name}");
        assert_eq!(record["native_priority"], name);
    }

    let result = first_page(
        &fixture,
        json!([
            edited(|i| {
                i["key"] = json!("PROJ-1");
                i["fields"]["priority"]["name"] = json!("");
                i["fields"]["issuetype"]["name"] = json!("");
            }),
            edited(|i| {
                i["key"] = json!("PROJ-2");
                i["fields"].as_object_mut().unwrap().remove("priority");
                i["fields"].as_object_mut().unwrap().remove("issuetype");
            }),
            edited(|i| {
                i["key"] = json!("PROJ-3");
                i["fields"]["issuetype"]["name"] = json!("Sub-task");
            }),
        ]),
    )
    .await;
    let records = &result.valid().records;
    for record in &records[..2] {
        assert_eq!(record["priority"], "None");
        assert!(record.get("native_priority").is_none());
        assert!(record.get("ext").is_none());
    }
    assert_eq!(
        records[2]["ext"],
        json!({"jira": {"issue_type": "Sub-task"}})
    );
}

#[tokio::test]
async fn the_list_fills_the_shared_issue_kind_and_selects_by_ref() {
    let fixture = Fixture::new();
    let (resolved, kinds) = fixture.resolve().unwrap();
    let declaration = resolved.panel_type;
    assert_eq!(
        declaration.kind.as_ref().unwrap().to_string(),
        "combine@1/issue-list"
    );
    assert!(declaration.produces.is_none() && declaration.columns.is_none());
    assert!(declaration.paging.is_none() && declaration.reads.is_none());
    assert!(kinds.reads.is_empty());
    let kind = kinds.filled.unwrap();
    let shared = KindRegistry::with_built_ins()
        .unwrap()
        .resolve(&KindId::parse("combine/issue-list").unwrap())
        .unwrap();
    assert_eq!(kind.kind_hash(), shared.kind_hash());
    assert_eq!(kind.record_type_name(), "combine/issue@1");
    let selection = kind.selection().unwrap();
    assert_eq!(selection.sets(), Some("selected_issue"));
    assert_eq!(selection.value(), Some("/ref"));
    let paging = kind.paging().unwrap();
    assert_eq!(paging.mode, PagingMode::Snapshot);
    assert_eq!(paging.key, "/ref");

    let result = first_page(&fixture, three_work_items()).await;
    let valid = result.valid();
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    assert_eq!(valid.records.len(), 3);
    for (record, key) in valid
        .records
        .iter()
        .zip(["PROJ-101", "PROJ-102", "PROJ-103"])
    {
        assert_eq!(record.pointer("/ref"), Some(&jira_ref(key)));
        assert!(record.get("updated_at").is_none());
    }

    let old = PluginRef::parse("jira@1/open-issues").unwrap();
    assert_eq!(
        resolve(&old, SPACE, &fixture.store.plugins, &LockInput::Missing)
            .unwrap_err()
            .1
            .code,
        ProblemCode::PluginWrongMajor
    );
    let installed = &fixture.store.plugins[0];
    let current = PluginRef::parse(&format!("jira@2/{PANEL}")).unwrap();
    for (release, hash, matches) in [
        ("1.0.0", installed.install.hash.as_str(), false),
        ("2.1.0", installed.install.hash.as_str(), false),
        ("2.2.0", &"0".repeat(64), false),
        ("2.2.0", installed.install.hash.as_str(), true),
    ] {
        let pin = json!({"version": 1, "plugins": {"jira": {"release": release, "hash": hash}}});
        let lock = parse_plugin_lock(pin.to_string().as_bytes()).unwrap();
        let result = resolve(
            &current,
            SPACE,
            &fixture.store.plugins,
            &LockInput::Loaded(&lock),
        );
        if matches {
            assert_eq!(result.unwrap().plugin.hash, installed.install.hash);
        } else {
            assert_eq!(result.unwrap_err().1.code, ProblemCode::LockfileMismatch);
        }
    }
}

#[tokio::test]
async fn an_empty_list_is_a_complete_result_with_no_rows() {
    let (report, calls) = run_panel(params("OPS", Some("none")), acli_json(&json!([]))).await;
    assert_eq!(calls.len(), 1);
    let valid = valid_of(report);
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    assert!(valid.records.is_empty() && valid.errors.is_empty());
    assert_eq!(
        valid.page,
        Some(json!({"next_cursor": null, "truncated": false}))
    );
}

#[tokio::test]
async fn a_full_default_snapshot_offers_the_next_limit() {
    let fixture = Fixture::new();
    let items: Vec<Value> = (1..=20)
        .map(|n| edited(|i| i["key"] = json!(format!("PROJ-{n}"))))
        .collect();
    let result = first_page(&fixture, json!(items)).await;
    assert_eq!(
        result.calls,
        [(
            LABEL.to_owned(),
            Some(json!({"jql": format!("project = \"PROJ\" AND {TAIL}"), "limit": 20}))
        )]
    );
    assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
    assert_eq!(result.valid().records.len(), 20);
    assert_page(&result, Some("40"), false);
}

fn numbered(count: u64) -> Value {
    Value::Array(
        (1..=count)
            .map(|n| edited(|i| i["key"] = json!(format!("PROJ-{n}"))))
            .collect(),
    )
}

#[tokio::test]
async fn page_size_resolves_in_all_four_precedence_tiers() {
    let fixture = Fixture::new();
    let cases = [
        (json!({}), json!({}), 20),
        (json!({}), json!({"paging.page_size": 31}), 31),
        (json!({}), json!({"jira.page_size": 42}), 42),
        (json!({"page_size": 13}), json!({}), 13),
        (
            json!({}),
            json!({"jira.page_size": 42, "paging.page_size": 31}),
            42,
        ),
        (
            json!({"page_size": 13}),
            json!({"paging.page_size": 31}),
            13,
        ),
        (
            json!({"page_size": 13}),
            json!({"jira.page_size": 42, "paging.page_size": 31}),
            13,
        ),
        (json!({"page_size": 1}), json!({}), 1),
        // A size past the cap asks acli for 50.
        (json!({"page_size": 200}), json!({}), 50),
        (json!({}), json!({"paging.page_size": 75}), 50),
        // Explicit bound parameters bypass their own (otherwise invalid) setting values.
        (
            json!({"jira_page_size": 11, "shared_page_size": 12}),
            json!({"jira.page_size": "bad", "paging.page_size": false}),
            11,
        ),
    ];
    for (explicit, settings, limit) in &cases {
        let mut body = params("PROJ", None);
        for (name, value) in explicit.as_object().unwrap() {
            body[name] = value.clone();
        }
        let result = fixture
            .run_resolved(
                body,
                Some(&space_settings(settings.clone())),
                None,
                acli_json(&json!([])),
            )
            .await
            .unwrap();
        assert_eq!(result.calls.len(), 1);
        assert_eq!(result.calls[0].1.as_ref().unwrap()["limit"], *limit);
        assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
        assert!(result.valid().records.is_empty());
        assert_page(&result, None, false);
    }
}

#[tokio::test]
async fn invalid_page_sizes_including_losing_bindings_stop_dispatch() {
    let fixture = Fixture::new();
    for bad in [json!(0), json!(201), json!(1.5), json!("20"), json!(false)] {
        for (parameter, key) in PAGE_PARAMS {
            let (body, settings, from) = match key {
                None => {
                    let mut body = params("PROJ", None);
                    body["page_size"] = bad.clone();
                    (body, None, ParamLevel::Panel)
                }
                Some(key) => {
                    let mut body = params("PROJ", None);
                    body["page_size"] = json!(17);
                    (
                        body,
                        Some(space_settings(json!({key: bad}))),
                        ParamLevel::Setting,
                    )
                }
            };
            let problem = fixture
                .run_resolved(body, settings.as_deref(), None, CliAnswer::denied())
                .await
                .unwrap_err();
            assert_eq!(problem.code, ProblemCode::InvalidParams);
            assert_eq!(problem.param.as_deref(), Some(parameter));
            assert_eq!(problem.setting.as_deref(), key);
            assert_eq!(problem.level, Some(from));
            assert!(fixture.sources.take_calls().is_empty());
        }
    }
}

#[tokio::test]
async fn snapshots_grow_by_the_page_size_until_the_cap() {
    let fixture = Fixture::new();
    for (size, limits, short_last) in [
        (None, &[20, 40, 50][..], false),
        (None, &[20, 40, 50][..], true),
        (Some(25), &[25, 50][..], false),
        (Some(50), &[50][..], false),
        (Some(200), &[50][..], false),
        (Some(1), &[1, 2][..], true),
    ] {
        let mut body = params("PROJ", None);
        if let Some(size) = size {
            body["page_size"] = json!(size);
        }
        let mut offered: Option<String> = None;
        for (index, &limit) in limits.iter().enumerate() {
            let next = limits.get(index + 1).map(u64::to_string);
            let count = if next.is_none() && short_last {
                limit - 1
            } else {
                limit
            };
            let mut response = numbered(count);
            // Keep provider order even when it's not sorted by the key.
            response.as_array_mut().unwrap().reverse();
            let result = fixture
                .run_resolved(body.clone(), None, offered.as_deref(), acli_json(&response))
                .await
                .unwrap();
            assert_eq!(result.calls.len(), 1);
            assert_eq!(result.calls[0].1.as_ref().unwrap()["limit"], limit);
            assert_page(&result, next.as_deref(), count == 50);
            assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
            let ids: Vec<&str> = result
                .valid()
                .records
                .iter()
                .map(|r| r["ref"]["id"].as_str().unwrap())
                .collect();
            let expected: Vec<String> = (1..=count).rev().map(|n| format!("PROJ-{n}")).collect();
            assert_eq!(ids, expected);
            offered = result.envelope()["page"]["next_cursor"]
                .as_str()
                .map(str::to_owned);
        }
        assert_eq!(offered, None, "{size:?}");
    }
}

#[tokio::test]
async fn invalid_raw_page_sizes_and_cursors_fail_before_calling_acli() {
    let fixture = Fixture::new();
    for parameter in PAGE_PARAMS.map(|(name, _)| name) {
        let mut body = params("PROJ", None);
        body[parameter] = json!("20");
        let result = fixture.run_raw(body, None, CliAnswer::denied()).await;
        assert_list_error(&result, "source_failed");
        assert!(result.calls.is_empty());
    }
    for cursor in [
        "", "020", "40.0", "30", "20", "51", "60", " 40", "40\n", "2e2",
    ] {
        let result = fixture
            .run_raw(params("PROJ", None), Some(cursor), CliAnswer::denied())
            .await;
        assert_list_error(&result, "source_failed");
        assert!(result.calls.is_empty(), "{cursor:?}");
    }
    let first = fixture
        .run_raw(params("PROJ", None), None, acli_json(&numbered(20)))
        .await;
    assert_eq!(first.calls[0].1.as_ref().unwrap()["limit"], 20);
    assert_page(&first, Some("40"), false);
}

#[tokio::test]
async fn more_work_items_than_requested_refuse_the_snapshot() {
    let fixture = Fixture::new();
    let result = first_page(&fixture, numbered(21)).await;
    let message = assert_list_error(&result, "source_failed");
    assert_eq!(message, "acli returned more work items than requested");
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
            [(LABEL.to_owned(), Some(json!({ "jql": jql, "limit": 20 })))],
            "{assignee:?}"
        );
        assert!(slot.matches_whole(&jql), "the entry takes {jql}");
    }
    let (_, calls) = run_panel(params("A_1", Some("@me")), acli_json(&json!([]))).await;
    assert_eq!(
        calls[0].1,
        Some(json!({
            "jql": format!("project = \"A_1\" AND assignee = currentUser() AND {TAIL}"),
            "limit": 20
        }))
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

/// 50 work items (the cap) with every text past the caps.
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
            one["fields"]["labels"] = json!((0..20).map(|_| "l".repeat(200)).collect::<Vec<_>>());
            one
        })
        .collect();
    let mut body = params("PROJ", None);
    body["page_size"] = json!(50);
    let result = Fixture::new()
        .run_raw(body, None, acli_json(&json!(items)))
        .await;
    let valid = result.valid();
    assert_eq!(valid.records.len(), 50);
    assert_within_caps(valid);
    assert_page(&result, None, true);
    let record = &valid.records[0];
    for (field, value) in [
        ("title", &record["title"]),
        ("native_state", &record["native_state"]),
        ("native_priority", &record["native_priority"]),
        ("ext type", &record["ext"]["jira"]["issue_type"]),
        ("assignee", &record["assignees"][0]),
        ("label", &record["labels"][0]),
    ] {
        assert!(
            value.as_str().unwrap().ends_with('\u{2026}'),
            "{field} is cut"
        );
    }
    assert_eq!(record["labels"].as_array().unwrap().len(), 16);
    // The 64-byte cut is exact: the assignee and every label stay within 64 UTF-8 bytes, and a
    // 200-byte label is cut to that limit, ellipsis included.
    let assignee = record["assignees"][0].as_str().unwrap();
    assert!(assignee.len() <= 64, "assignee is {} bytes", assignee.len());
    for label in record["labels"].as_array().unwrap() {
        let label = label.as_str().unwrap();
        assert!(label.len() <= 64, "label is {} bytes", label.len());
    }
    let first = record["labels"][0].as_str().unwrap();
    assert_eq!(first.len(), 64, "a long label is cut to exactly 64 bytes");
    assert_eq!(first, format!("{}\u{2026}", "l".repeat(61)));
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

/// The README's entries, in the order the block lists them.
fn readme_entries() -> Vec<CliEntry> {
    parse_host_settings(&readme_settings())
        .expect("the README's entries parse as settings.json")
        .entries()
        .to_vec()
}

fn readme_entry_by(label: &str) -> CliEntry {
    readme_entries()
        .into_iter()
        .find(|entry| entry.label == label)
        .unwrap_or_else(|| panic!("the README has an entry {label}"))
}

fn readme_jql_slot() -> SlotPattern {
    match readme_entry_by(LABEL).slots.get("jql") {
        Some(Slot::String(pattern)) => pattern.clone(),
        other => panic!("a string jql slot, got {other:?}"),
    }
}

#[test]
fn the_readme_allowlist_entry_parses_and_matches_the_manifest() {
    let manifest = manifest();
    let entry = readme_entry_by(LABEL);
    assert_eq!(entry.label, LABEL);
    let mut labels: Vec<String> = readme_entries().into_iter().map(|e| e.label).collect();
    labels.sort();
    let mut capabilities = manifest.capabilities.clone();
    capabilities.sort();
    assert_eq!(capabilities, labels);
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
            "key,issuetype,summary,status,priority,assignee,labels",
            "--limit",
            "{limit}",
            "--json"
        ]
    );
    let names: BTreeSet<&str> = entry.slots.keys().map(String::as_str).collect();
    assert_eq!(names, BTreeSet::from(["jql", "limit"]));
    assert_eq!(entry.slots["limit"], Slot::Integer { min: 1, max: 50 });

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

/// The limit slot is a number the entry bounds, so the argument can't carry anything else.
#[test]
fn the_limit_slot_takes_only_1_to_50() {
    let entry = readme_entry_by(LABEL);
    let jql = format!("project = \"PROJ\" AND {TAIL}");
    let resolves = |slots: &Value| entry.resolve(Some(&slots.to_string()));
    let expected = |limit: u64| -> Vec<String> {
        [
            "jira",
            "workitem",
            "search",
            "--jql",
            jql.as_str(),
            "--fields",
            "key,issuetype,summary,status,priority,assignee,labels",
            "--limit",
            &limit.to_string(),
            "--json",
        ]
        .map(str::to_owned)
        .to_vec()
    };
    for limit in [1, 50] {
        let slots = json!({"jql": jql, "limit": limit});
        assert_eq!(resolves(&slots).unwrap(), expected(limit));
    }
    for bad in [json!(0), json!(51), json!(1.5), json!("20")] {
        let slots = json!({"jql": jql, "limit": bad});
        assert!(resolves(&slots).is_err(), "{slots}");
    }
    assert!(resolves(&json!({"jql": jql})).is_err(), "a missing limit");
}

/// The 1.0.0 settings: the README's entry with its words and slots as 1.x shipped them.
fn readme_settings_1_0_0() -> Value {
    let mut settings: Value = serde_json::from_str(&readme_settings()).unwrap();
    let entry = &mut settings["cli"][0];
    entry["args"] = json!([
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
    ]);
    entry["slots"].as_object_mut().unwrap().remove("limit");
    settings
}

#[test]
fn the_readme_has_migration_notes_from_1x_to_2_0_0() {
    let readme = file_text("README.md");
    assert_eq!(readme.matches("```json\n").count(), 1);
    let (_, upgrade) = readme.split_once("## Upgrading to 2.0.0").unwrap();
    let section = upgrade
        .split_once("\n## ")
        .map_or(upgrade, |(section, _)| section);
    for needle in [
        "| `jira-issues` | Replace |",
        "combine approvals approve jira-issues",
        "combine plugin install plugins/jira",
        "`jira@1/open-issues`",
        "`plugin_wrong_major`",
        "`jira@2/issue-list`",
        "`.workspace/plugins.lock.json`",
        "`2.0.0`",
        "`lockfile_mismatch`",
        "`changed`",
    ] {
        assert!(section.contains(needle), "the notes have {needle}");
    }
    assert!(!section.contains("```json"));

    let old = parse_host_settings(&readme_settings_1_0_0().to_string()).unwrap();
    let old_hash = old.entries()[0].definition_hash.clone();
    let new_text = readme_settings();
    let new_hash = parse_host_settings(&new_text).unwrap().entries()[0]
        .definition_hash
        .clone();
    assert_ne!(old_hash, new_hash);

    let mut merged: Value = serde_json::from_str(&new_text).unwrap();
    merged["approvals"] = json!({ LABEL: old_hash });
    let settings = parse_host_settings(&merged.to_string()).unwrap();
    assert_eq!(settings.state(&settings.entries()[0]), EntryState::Changed);
    merged["approvals"] = json!({ LABEL: new_hash });
    let settings = parse_host_settings(&merged.to_string()).unwrap();
    assert_eq!(settings.state(&settings.entries()[0]), EntryState::Approved);

    let entries = merged["cli"].as_array_mut().unwrap();
    entries.push(entries[0].clone());
    assert_eq!(
        parse_host_settings(&merged.to_string()).unwrap_err().detail,
        "cli[4].label repeats the label of cli[0]"
    );
}

// --- The Issue detail panel.

const ADF_CASES: &str = include_str!("fixtures/jira/adf-markdown.json");
const DETAIL_CASES: &str = include_str!("fixtures/jira/issue-detail.json");
const MARKER: &str = "\n\n… (truncated)";

fn json_answer(label: &str, value: &Value) -> CliAnswer {
    CliAnswer::value(
        label,
        CliValue::Json(value.to_string().into()),
        NOW - 1_000,
        TraceOutcome::Ok,
    )
}

fn text_answer(label: &str, text: &str) -> CliAnswer {
    CliAnswer::value(
        label,
        CliValue::Text(text.into()),
        NOW - 1_000,
        TraceOutcome::Ok,
    )
}

/// A failure of the entry `label` as the broker words it: `<label>: <message>`.
fn refused_by(label: &str, code: CliErrorCode, message: &str) -> CliAnswer {
    CliAnswer::refused(label, code, format!("{label}: {message}"))
}

fn exit1(label: &str) -> CliAnswer {
    exit_with(label, 1)
}

fn exit_with(label: &str, status: i32) -> CliAnswer {
    refused_by(
        label,
        CliErrorCode::SourceFailed,
        &format!("the command exited with status {status}"),
    )
}

fn auth_ok() -> CliAnswer {
    text_answer(SIGN_IN, "✓ Authenticated")
}

/// The ref of a Jira issue of the panel's site: its scope is the key's project.
fn issue_ref(key: &str) -> Value {
    let project = key.split('-').next().unwrap();
    json!({"backend": "jira", "site": SITE, "scope": project, "id": key})
}

fn pr_ref(scope: &str, id: &str) -> Value {
    json!({"backend": "github", "site": "github.com", "scope": scope, "id": id})
}

fn selection(pairs: &[(&str, &Value)], last: Option<&str>) -> SelectionContext {
    SelectionContext {
        state: pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).clone()))
            .collect::<BTreeMap<_, _>>(),
        last: last.map(str::to_owned),
    }
}

fn selected_issue(key: &str) -> Option<SelectionContext> {
    Some(selection(
        &[("selected_issue", &issue_ref(key))],
        Some("selected_issue"),
    ))
}

fn selected_pr() -> Option<SelectionContext> {
    Some(selection(
        &[("selected_pr", &pr_ref("acme/widgets", "7"))],
        Some("selected_pr"),
    ))
}

/// What `gh pr view` gives for pull request 7.
fn gh_pr(title: &str, branch: &str, body: Option<&str>) -> CliAnswer {
    json_answer(
        PR_READ,
        &json!({"number": 7, "title": title, "headRefName": branch, "body": body}),
    )
}

/// The lookup's answer for `key`, with only the fields the entry asks for.
fn detail_view(key: &str) -> Value {
    json!({
        "key": key,
        "id": "10045",
        "fields": {
            "summary": format!("Synthetic work item {key}"),
            "status": {"name": "In Progress", "statusCategory": {"key": "indeterminate"}},
            "assignee": null,
            "priority": null,
            "labels": [],
            "description": null,
            "updated": "2026-03-03T17:05:06.123+0530"
        }
    })
}

fn detail_params() -> Value {
    json!({"site": SITE})
}

fn call(label: &str, args: Option<Value>) -> (String, Option<Value>) {
    (label.to_owned(), args)
}

fn sign_in_call() -> (String, Option<Value>) {
    call(SIGN_IN, None)
}

fn lookup_call(key: &str) -> (String, Option<Value>) {
    call(LOOKUP, Some(json!({ "key": key })))
}

fn pr_call() -> (String, Option<Value>) {
    call(
        PR_READ,
        Some(json!({"number": 7, "repo": "github.com/acme/widgets"})),
    )
}

impl Fixture {
    /// A run of the detail panel with the scripted `answers`, over the parameter resolver.
    async fn detail(
        &self,
        params: Value,
        selection: Option<SelectionContext>,
        answers: Vec<CliAnswer>,
    ) -> Executed {
        *self.sources.answers.lock().unwrap() = VecDeque::from(answers);
        self.detail_run(params, selection, true).await
    }

    /// The same, over the raw loader: the parameters aren't resolved first.
    async fn detail_raw(
        &self,
        params: Value,
        selection: Option<SelectionContext>,
        answers: Vec<CliAnswer>,
    ) -> Executed {
        *self.sources.answers.lock().unwrap() = VecDeque::from(answers);
        self.detail_run(params, selection, false).await
    }

    /// One run of the detail panel, answered by whatever the fixture's engine calls.
    async fn detail_run(
        &self,
        params: Value,
        selection: Option<SelectionContext>,
        resolve_first: bool,
    ) -> Executed {
        let (resolved, kinds) = self.resolve_ref(&format!("jira@2/{DETAIL}")).unwrap();
        let params = if resolve_first {
            resolved_params(&resolved, params, None).unwrap().json
        } else {
            params.to_string()
        };
        let plugin = &resolved.plugin;
        let kind = kinds.filled.as_deref().expect("the panel fills a kind");
        let descriptor = kind_descriptor(&plugin.manifest.name, kind);
        let run = self
            .engine
            .run_in(
                SpaceId(SPACE.to_owned()),
                LoaderRequest {
                    checkout: None,
                    page: None,
                    source: plugin.loaders[&resolved.panel_type.loader].to_string(),
                    params,
                    selection,
                    allowed_cli: Some(plugin.manifest.capabilities.clone()),
                    mcp_access: combined::ports::McpAccess::Denied,
                    events: LoaderEvents::default(),
                    stream_mode: combined::ports::StreamMode::Off,
                    time_limit_secs: combined::model::TIME_LIMIT_DEFAULT_SECS,
                    record_schema: Some(kind.record_schema()),
                },
            )
            .await
            .expect("the engine answers");
        let registry = RecordTypeRegistry::shipped().expect("the shipped schemas load");
        let report = finish_scheduled_run(registry, &descriptor, Some(kind), &run);
        Executed {
            run,
            report,
            calls: self.sources.take_calls(),
        }
    }
}

impl Executed {
    fn record(&self) -> &Value {
        let [record] = self.valid().records.as_slice() else {
            panic!("expected one record, got {:?}", self.report);
        };
        record
    }

    fn assert_empty(&self) {
        let valid = self.valid();
        assert!(valid.records.is_empty(), "{:?}", valid.records);
        assert!(valid.errors.is_empty(), "{:?}", valid.errors);
    }

    /// The one error of a run that shows nothing else, as (source, code, message).
    fn error(&self) -> (String, String, String) {
        let valid = self.valid();
        assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors);
        let [error] = valid.errors.as_slice() else {
            panic!("expected one error, got {:?}", valid.errors);
        };
        let text = |name: &str| error[name].as_str().unwrap().to_owned();
        (text("source"), text("code"), text("message"))
    }
}

/// The bytes of `text` as the loader counts them: its JSON text between the quotes.
fn escaped_bytes(text: &str) -> usize {
    text.chars()
        .map(|c| match c {
            '"' | '\\' => 2,
            c if (c as u32) < 0x20 => 6,
            c => c.len_utf8(),
        })
        .sum()
}

fn adf_text(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

fn adf_paragraph(content: Vec<Value>) -> Value {
    json!({"type": "paragraph", "content": content})
}

fn adf_doc(content: Vec<Value>) -> Value {
    json!({"type": "doc", "version": 1, "content": content})
}

/// The detail of PROJ-45 whose description is `adf`.
async fn body_of(fixture: &Fixture, adf: Value) -> String {
    let mut view = detail_view("PROJ-45");
    view["fields"]["description"] = adf;
    let result = fixture
        .detail(
            detail_params(),
            selected_issue("PROJ-45"),
            vec![auth_ok(), json_answer(LOOKUP, &view)],
        )
        .await;
    result.record()["body_markdown"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// The detail of PROJ-45 with one comment whose body is `adf`.
async fn comment_body_of(fixture: &Fixture, adf: Value) -> String {
    let mut view = detail_view("PROJ-45");
    view["fields"]["comment"] = json!({
        "total": 1,
        "comments": [{"author": null, "created": "2026-03-03T17:05:06Z", "body": adf}]
    });
    let result = fixture
        .detail(
            detail_params(),
            selected_issue("PROJ-45"),
            vec![auth_ok(), json_answer(LOOKUP, &view)],
        )
        .await;
    result.record()["comments"][0]["body_markdown"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn the_converter_fixtures_pass() {
    let fixture = Fixture::new();
    let cases: Value = serde_json::from_str(ADF_CASES).unwrap();
    let cases = cases["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 84);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let body = body_of(&fixture, case["adf"].clone()).await;
        assert_eq!(body, case["markdown"].as_str().unwrap(), "{name}");
    }
}

#[tokio::test]
async fn the_converter_holds_its_bounds() {
    let fixture = Fixture::new();

    let long = "a".repeat(70_000);
    let body = body_of(
        &fixture,
        adf_doc(vec![adf_paragraph(vec![adf_text(&long)])]),
    )
    .await;
    assert!(
        escaped_bytes(&body) <= 65_536,
        "{} bytes",
        escaped_bytes(&body)
    );
    let kept = body
        .strip_suffix(MARKER)
        .expect("it ends with the cut marker");
    assert!(!kept.is_empty() && long.starts_with(kept));

    let mut nested = adf_paragraph(vec![adf_text("deep")]);
    for _ in 0..40 {
        nested = json!({"type": "blockquote", "content": [nested]});
    }
    assert_eq!(
        body_of(&fixture, adf_doc(vec![nested])).await,
        "… (truncated)"
    );

    // 10,500 text nodes: the walk stops at the 10,000th node, the paragraph itself being one.
    let nodes: Vec<Value> = (0..10_500).map(|i| adf_text(&format!("n{i} "))).collect();
    let body = body_of(&fixture, adf_doc(vec![adf_paragraph(nodes)])).await;
    assert!(
        body.ends_with(&format!("n9998{MARKER}")),
        "{}",
        &body[body.len() - 40..]
    );
    assert!(!body.contains("n9999") && body.contains("n9997 n9998"));
    assert!(escaped_bytes(&body) <= 65_536);

    // 6,000 paragraphs: the line breaks between them take 6 bytes each, so the size cut comes first.
    let paragraphs: Vec<Value> = (1..=6_000)
        .map(|i| adf_paragraph(vec![adf_text(&format!("p{i}"))]))
        .collect();
    let body = body_of(&fixture, adf_doc(paragraphs)).await;
    assert!(body.starts_with("p1\n\np2\n\n") && body.ends_with(MARKER));
    assert!(!body.contains("p6000") && escaped_bytes(&body) <= 65_536);

    let comment = comment_body_of(
        &fixture,
        adf_doc(vec![adf_paragraph(vec![adf_text(&"c".repeat(20_000))])]),
    )
    .await;
    assert!(comment.ends_with(MARKER) && escaped_bytes(&comment) <= 16_384);

    let prefix = "https://example.org/";
    let exact = format!("{prefix}{}", "a".repeat(2_048 - prefix.len()));
    let over = format!("{exact}a");
    let link = |href: &str| {
        adf_doc(vec![adf_paragraph(vec![json!({
            "type": "text", "text": "x",
            "marks": [{"type": "link", "attrs": {"href": href}}]
        })])])
    };
    assert_eq!(
        body_of(&fixture, link(&exact)).await,
        format!("[x]({exact})")
    );
    assert_eq!(body_of(&fixture, link(&over)).await, "x");

    let marked = adf_doc(vec![adf_paragraph(vec![
        json!({"type": "text", "text": "bold", "marks": [{"type": "strong"}]}),
        adf_text(" and "),
        json!({
            "type": "text", "text": "link",
            "marks": [{"type": "link", "attrs": {"href": "https://example.org/c"}}]
        }),
    ])]);
    assert_eq!(
        comment_body_of(&fixture, marked).await,
        "**bold** and [link](https://example.org/c)"
    );
}

/// A lone surrogate can't sit in the fixture files or in a Rust string, so this answer is raw
/// JSON text with the escapes in it.
#[tokio::test]
async fn lone_surrogates_become_replacement_characters() {
    let raw = r#"{"key":"PROJ-45","fields":{"summary":"T\ud800",
        "status":{"name":"Open","statusCategory":{"key":"new"}},
        "updated":"2026-03-03T17:05:06Z",
        "description":{"type":"doc","version":1,"content":[{"type":"paragraph","content":[
            {"type":"text","text":"a\ud800b\udc00c😀"}]}]},
        "comment":{"total":1,"comments":[{"author":{"displayName":"A\udc00"},
            "created":"2026-03-03T17:05:06Z","body":null}]}}}"#;
    let answer = CliAnswer::value(
        LOOKUP,
        CliValue::Json(raw.into()),
        NOW - 1_000,
        TraceOutcome::Ok,
    );
    let result = Fixture::new()
        .detail(
            detail_params(),
            selected_issue("PROJ-45"),
            vec![auth_ok(), answer],
        )
        .await;
    let record = result.record();
    assert_eq!(record["body_markdown"], "a\u{FFFD}b\u{FFFD}c😀");
    assert_eq!(record["issue"]["title"], "T\u{FFFD}");
    assert_eq!(record["comments"][0]["author"], "A\u{FFFD}");
}

#[tokio::test]
async fn the_detail_fixtures_pass() {
    let fixture = Fixture::new();
    let file: Value = serde_json::from_str(DETAIL_CASES).unwrap();
    assert_eq!(file["site"], SITE);
    let cases = file["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 7);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let key = case["key"].as_str().unwrap();
        let result = fixture
            .detail(
                detail_params(),
                selected_issue(key),
                vec![auth_ok(), json_answer(LOOKUP, &case["view"])],
            )
            .await;
        assert_eq!(result.calls, [sign_in_call(), lookup_call(key)], "{name}");
        assert_eq!(result.record(), &case["detail"], "{name}");
        assert_eq!(result.valid().outcome(), ResultOutcome::Complete, "{name}");
    }
}

type WorkItemEdit = (&'static str, Box<dyn Fn(&mut Value)>);

#[tokio::test]
async fn malformed_work_items_are_source_failed() {
    let fixture = Fixture::new();
    let edits: Vec<WorkItemEdit> = vec![
        (
            "a missing updated",
            Box::new(|v| {
                v["fields"].as_object_mut().unwrap().remove("updated");
            }),
        ),
        (
            "an invalid updated",
            Box::new(|v| v["fields"]["updated"] = json!("yesterday")),
        ),
        (
            "an impossible date",
            Box::new(|v| v["fields"]["updated"] = json!("2026-02-30T10:00:00Z")),
        ),
        (
            "an offset without minutes",
            Box::new(|v| v["fields"]["updated"] = json!("2026-03-03T10:00:00+05")),
        ),
        (
            "an unknown status category",
            Box::new(|v| {
                v["fields"]["status"]["statusCategory"]["key"] = json!("undefined");
            }),
        ),
        (
            "a non-string summary",
            Box::new(|v| v["fields"]["summary"] = json!(7)),
        ),
        (
            "a total below the page length",
            Box::new(|v| {
                v["fields"]["comment"] = json!({"total": 1, "comments": [
                {"author": null, "created": "2026-03-03T10:00:00Z", "body": null},
                {"author": null, "created": "2026-03-03T10:00:00Z", "body": null}]});
            }),
        ),
        (
            "an invalid comment time",
            Box::new(|v| {
                v["fields"]["comment"] = json!({"total": 1, "comments": [
                {"author": null, "created": "2026-03-03", "body": null}]});
            }),
        ),
        (
            "a string description",
            Box::new(|v| v["fields"]["description"] = json!("plain text")),
        ),
        (
            "a non-string author name",
            Box::new(|v| {
                v["fields"]["comment"] = json!({"total": 1, "comments": [
                {"author": {"displayName": 5}, "created": "2026-03-03T10:00:00Z", "body": null}]});
            }),
        ),
        ("an invalid key", Box::new(|v| v["key"] = json!("proj-45"))),
    ];
    for (name, edit) in edits {
        let mut view = detail_view("PROJ-45");
        edit(&mut view);
        let result = fixture
            .detail(
                detail_params(),
                selected_issue("PROJ-45"),
                vec![auth_ok(), json_answer(LOOKUP, &view)],
            )
            .await;
        let (source, code, message) = result.error();
        assert_eq!(
            (source.as_str(), code.as_str()),
            (LOOKUP, "source_failed"),
            "{name}"
        );
        assert!(
            message.starts_with("acli returned an invalid work item"),
            "{name}: {message}"
        );
    }
    let result = fixture
        .detail(
            detail_params(),
            selected_issue("PROJ-45"),
            vec![
                auth_ok(),
                json_answer(LOOKUP, &json!(["not", "an", "object"])),
            ],
        )
        .await;
    assert_eq!(result.error().1, "source_failed");
}

#[tokio::test]
async fn comments_past_the_caps_are_counted_not_shown() {
    let fixture = Fixture::new();
    let comment = |body: &str| {
        json!({
            "author": {"displayName": "Ada Example"},
            "created": "2026-03-03T10:00:00Z",
            "body": adf_doc(vec![adf_paragraph(vec![adf_text(body)])])
        })
    };
    let run = |view: Value| {
        fixture.detail(
            detail_params(),
            selected_issue("PROJ-45"),
            vec![auth_ok(), json_answer(LOOKUP, &view)],
        )
    };

    let mut view = detail_view("PROJ-45");
    view["fields"]["comment"] = json!({
        "total": 150,
        "comments": (0..150).map(|i| comment(&format!("note {i}"))).collect::<Vec<_>>()
    });
    let result = run(view).await;
    let record = result.record();
    assert_eq!(record["comments"].as_array().unwrap().len(), 100);
    assert_eq!(record["comments_total"], 150);
    assert!(record.get("comments_coverage").is_none());
    assert_eq!(record["comments"][99]["body_markdown"], "note 99");

    let mut view = detail_view("PROJ-45");
    view["fields"]["comment"] = json!({
        "total": 30,
        "comments": (0..30).map(|_| comment(&"b".repeat(15_000))).collect::<Vec<_>>()
    });
    let result = run(view).await;
    let record = result.record();
    let kept = record["comments"].as_array().unwrap().len();
    assert!((1..30).contains(&kept), "{kept} comments kept");
    assert_eq!(record["comments_total"], 30);
    assert!(record.to_string().len() <= 262_144);

    let mut view = detail_view("PROJ-45");
    view["fields"]["summary"] = json!("t".repeat(1_000));
    view["fields"]["labels"] = json!((0..30).map(|i| format!("label-{i}")).collect::<Vec<_>>());
    view["fields"]["comment"] = json!({
        "total": 1,
        "comments": [{
            "author": {"displayName": "n".repeat(300)},
            "created": "2026-03-03T10:00:00Z", "body": null
        }]
    });
    let result = run(view).await;
    let record = result.record();
    let title = record["issue"]["title"].as_str().unwrap();
    assert_eq!(title.len(), 512);
    assert!(title.ends_with('…'));
    assert_eq!(record["issue"]["labels"].as_array().unwrap().len(), 16);
    let author = record["comments"][0]["author"].as_str().unwrap();
    assert_eq!(author.len(), 256);
    assert!(record.get("comments_total").is_none());
    assert_eq!(record["comments_coverage"], "All comments shown");
}

/// acli gives a comment's ID as digits. Its link is Jira's own form, on the site of the panel.
#[tokio::test]
async fn a_comment_has_its_id_and_its_link() {
    let fixture = Fixture::new();
    let mut view = detail_view("PROJ-45");
    let ids = [json!("10042"), json!(7), json!("7&x=1"), json!("")];
    let comments: Vec<Value> = ids
        .iter()
        .map(|id| {
            let mut comment = plain_comment(1);
            comment["id"] = id.clone();
            comment
        })
        .chain([plain_comment(1)])
        .collect();
    view["fields"]["comment"] = json!({"total": 5, "comments": comments});
    let result = fixture
        .detail(
            detail_params(),
            selected_issue("PROJ-45"),
            vec![auth_ok(), json_answer(LOOKUP, &view)],
        )
        .await;
    let record = result.record();
    let shown = record["comments"].as_array().unwrap();
    let issue = record["issue"]["url"].as_str().unwrap();
    assert_eq!(shown[0]["id"], "10042");
    assert_eq!(shown[0]["url"], format!("{issue}?focusedCommentId=10042"));
    assert_eq!(shown.len(), 5);
    for comment in &shown[1..] {
        assert!(comment.get("id").is_none() && comment.get("url").is_none());
    }
}

/// A comment of `bytes` letters, as acli gives one.
fn plain_comment(bytes: usize) -> Value {
    json!({
        "author": {"displayName": "Ada Example"},
        "created": "2026-03-03T10:00:00Z",
        "body": adf_doc(vec![adf_paragraph(vec![adf_text(&"c".repeat(bytes))])])
    })
}

/// A total is 21 bytes shorter than the coverage it replaces, so a list just over the cap with the
/// coverage would fit whole with a total, which the daemon refuses (#368).
#[tokio::test]
async fn a_total_is_never_only_the_comments_shown() {
    const CAP: usize = 262_144;
    let fixture = Fixture::new();
    let run = |last: usize| {
        let mut view = detail_view("PROJ-45");
        view["fields"]["description"] =
            adf_doc(vec![adf_paragraph(vec![adf_text(&"b".repeat(65_000))])]);
        let mut comments = vec![plain_comment(15_000); 12];
        comments.push(plain_comment(last));
        view["fields"]["comment"] = json!({"total": 13, "comments": comments});
        fixture.detail(
            detail_params(),
            selected_issue("PROJ-45"),
            vec![auth_ok(), json_answer(LOOKUP, &view)],
        )
    };
    let size = run(1).await.record().to_string().len();
    for (over, shown) in [(0, 13), (1, 12), (21, 12)] {
        let result = run(1 + CAP + over - size).await;
        let record = result.record();
        assert_eq!(
            record["comments"].as_array().unwrap().len(),
            shown,
            "{over}"
        );
        if over == 0 {
            assert_eq!(record.to_string().len(), CAP);
            assert_eq!(record["comments_coverage"], "All comments shown");
        } else {
            assert_eq!(record["comments_total"], 13, "{over}");
        }
    }
}

#[tokio::test]
async fn without_a_total_coverage_is_said_only_of_comments_left_out() {
    let fixture = Fixture::new();
    for (comment, shown, coverage) in [
        (None, 0, None),
        (Some(json!({"comments": []})), 0, None),
        (
            Some(json!({"comments": vec![plain_comment(3); 2]})),
            2,
            None,
        ),
        (
            Some(json!({"comments": vec![plain_comment(3); 101]})),
            100,
            Some("More comments not counted"),
        ),
        (
            Some(json!({"comments": vec![plain_comment(15_000); 30]})),
            17,
            Some("More comments not counted"),
        ),
    ] {
        let mut view = detail_view("PROJ-45");
        if let Some(comment) = comment {
            view["fields"]["comment"] = comment;
        }
        let result = fixture
            .detail(
                detail_params(),
                selected_issue("PROJ-45"),
                vec![auth_ok(), json_answer(LOOKUP, &view)],
            )
            .await;
        let record = result.record();
        assert_eq!(record["comments"].as_array().unwrap().len(), shown);
        assert!(record.get("comments_total").is_none(), "{shown}");
        assert_eq!(
            record.get("comments_coverage").and_then(Value::as_str),
            coverage,
            "{shown}"
        );
    }
}

#[tokio::test]
async fn a_pull_request_key_in_its_title_branch_or_body_shows_that_issue() {
    let fixture = Fixture::new();
    for (title, branch, body) in [
        ("PROJ-45: fix it", "fix", "text"),
        ("Fix it", "PROJ-45-fix", "text"),
        ("Fix it", "fix", "Closes PROJ-45."),
    ] {
        let result = fixture
            .detail(
                detail_params(),
                selected_pr(),
                vec![
                    gh_pr(title, branch, Some(body)),
                    auth_ok(),
                    json_answer(LOOKUP, &detail_view("PROJ-45")),
                ],
            )
            .await;
        assert_eq!(
            result.calls,
            [pr_call(), sign_in_call(), lookup_call("PROJ-45")],
            "{title} / {branch} / {body}"
        );
        assert_eq!(result.record()["issue"]["ref"]["id"], "PROJ-45");
    }
}

#[tokio::test]
async fn a_pull_request_without_a_key_shows_empty() {
    let fixture = Fixture::new();
    for body in [None, Some(""), Some("no key here, proj-45 or P-1")] {
        let result = fixture
            .detail(
                detail_params(),
                selected_pr(),
                vec![gh_pr("Fix it", "fix", body)],
            )
            .await;
        assert_eq!(result.calls, [pr_call()]);
        result.assert_empty();
        assert_eq!(result.valid().outcome(), ResultOutcome::Complete);
    }
}

#[tokio::test]
async fn with_several_keys_the_first_of_the_project_wins_else_the_first() {
    let fixture = Fixture::new();
    let with = |project: Option<&str>| {
        let mut params = detail_params();
        if let Some(project) = project {
            params["project"] = json!(project);
        }
        params
    };
    for (project, title, branch, body, key) in [
        (
            Some("PROJ"),
            "UTF-8 fix",
            "OPS-3-x",
            "PROJ-9 PROJ-10",
            "PROJ-9",
        ),
        (None, "OPS-1", "PROJ-2", "", "OPS-1"),
        (None, "PROJ-3 and PROJ-2", "fix", "", "PROJ-3"),
        (Some("PROJ"), "OPS-1", "fix", "PROJ-2", "PROJ-2"),
        (None, "UTF-8 fix", "fix", "PROJ-2", "UTF-8"),
    ] {
        let result = fixture
            .detail(
                with(project),
                selected_pr(),
                vec![
                    gh_pr(title, branch, Some(body)),
                    auth_ok(),
                    json_answer(LOOKUP, &detail_view(key)),
                ],
            )
            .await;
        assert_eq!(
            result.calls,
            [pr_call(), sign_in_call(), lookup_call(key)],
            "{project:?} {title} {branch} {body}"
        );
    }

    // D-AC3: with a project set and none of its keys in the text, nothing is shown.
    let result = fixture
        .detail(
            with(Some("PROJ")),
            selected_pr(),
            vec![gh_pr("UTF-8 fix", "fix", Some("OPS-7"))],
        )
        .await;
    assert_eq!(result.calls, [pr_call()]);
    result.assert_empty();
}

#[tokio::test]
async fn the_key_scan_follows_the_story_pattern_in_linear_time() {
    let fixture = Fixture::new();
    let long = format!("{} PROJ-5", "A".repeat(1_000_000));
    let cases: Vec<(Option<&str>, String, Option<&str>)> = vec![
        (None, "aPROJ-1".to_owned(), Some("PROJ-1")),
        (Some("PROJ"), "XPROJ-1".to_owned(), None),
        (None, "PROJ-12abc".to_owned(), Some("PROJ-12")),
        (None, "A-1 AB-2".to_owned(), Some("AB-2")),
        (None, "AB- x".to_owned(), None),
        (None, "proj-45".to_owned(), None),
        (None, "ABCDEFGHIJK-1".to_owned(), None),
        (None, "PROJ-007".to_owned(), None),
        (None, "AB_C-9".to_owned(), Some("AB_C-9")),
        (None, long, Some("PROJ-5")),
    ];
    for (project, text, key) in cases {
        let mut params = detail_params();
        if let Some(project) = project {
            params["project"] = json!(project);
        }
        let mut answers = vec![gh_pr(&text, "fix", None)];
        let mut calls = vec![pr_call()];
        if let Some(key) = key {
            answers.push(auth_ok());
            answers.push(json_answer(LOOKUP, &detail_view(key)));
            calls.extend([sign_in_call(), lookup_call(key)]);
        }
        let result = fixture.detail(params, selected_pr(), answers).await;
        assert_eq!(
            result.calls,
            calls,
            "{}",
            &text[text.len().saturating_sub(40)..]
        );
        if key.is_none() {
            result.assert_empty();
        }
    }
}

#[tokio::test]
async fn a_pull_request_off_github_com_shows_empty_without_a_call() {
    let fixture = Fixture::new();
    let refs = [
        json!({"backend": "github", "site": "ghe.example.com", "scope": "acme/widgets", "id": "7"}),
        json!({"backend": "gitlab", "site": "github.com", "scope": "acme/widgets", "id": "7"}),
        pr_ref("acme", "7"),
        pr_ref("acme/widgets", "0"),
        pr_ref("acme/widgets", "07"),
        pr_ref("acme/widgets", "2147483648"),
        pr_ref("acme/widgets", "7 --web"),
    ];
    for value in refs {
        let selection = selection(&[("selected_pr", &value)], Some("selected_pr"));
        let result = fixture
            .detail(detail_params(), Some(selection), vec![])
            .await;
        assert!(result.calls.is_empty(), "{value}");
        result.assert_empty();
    }
}

#[tokio::test]
async fn pull_request_read_failures_are_errors() {
    let fixture = Fixture::new();
    let cases = [
        (exit_with(PR_READ, 4), "auth_required"),
        (exit1(PR_READ), "source_failed"),
        (
            refused_by(
                PR_READ,
                CliErrorCode::SourceFailed,
                "the command couldn't be started",
            ),
            "source_failed",
        ),
        (
            refused_by(
                PR_READ,
                CliErrorCode::BadArgs,
                "number doesn't match its range",
            ),
            "source_failed",
        ),
        (
            refused_by(
                PR_READ,
                CliErrorCode::SourceTimeout,
                "the command ran past its limit",
            ),
            "source_timeout",
        ),
        (
            refused_by(
                PR_READ,
                CliErrorCode::RateLimited,
                "the source is backing off",
            ),
            "rate_limited",
        ),
        (
            json_answer(
                PR_READ,
                &json!({"number": 8, "title": "PROJ-1", "headRefName": "x", "body": null}),
            ),
            "source_failed",
        ),
        (
            json_answer(
                PR_READ,
                &json!({"number": 7, "title": 1, "headRefName": "x"}),
            ),
            "source_failed",
        ),
        (json_answer(PR_READ, &json!([])), "source_failed"),
    ];
    for (answer, expected) in cases {
        let result = fixture
            .detail(
                detail_params(),
                selected_pr(),
                vec![
                    answer,
                    auth_ok(),
                    json_answer(LOOKUP, &detail_view("PROJ-1")),
                ],
            )
            .await;
        assert_eq!(result.calls, [pr_call()], "{expected}");
        let (source, code, _) = result.error();
        assert_eq!((source.as_str(), code.as_str()), (PR_READ, expected));
    }
}

#[tokio::test]
async fn a_key_the_site_does_not_hold_shows_empty() {
    let fixture = Fixture::new();
    let result = fixture
        .detail(
            detail_params(),
            selected_issue("PROJ-404"),
            vec![auth_ok(), exit1(LOOKUP)],
        )
        .await;
    assert_eq!(result.calls, [sign_in_call(), lookup_call("PROJ-404")]);
    result.assert_empty();
    assert_eq!(result.valid().outcome(), ResultOutcome::Complete);

    let result = fixture
        .detail(
            detail_params(),
            selected_pr(),
            vec![gh_pr("UTF-8", "fix", None), auth_ok(), exit1(LOOKUP)],
        )
        .await;
    assert_eq!(
        result.calls,
        [pr_call(), sign_in_call(), lookup_call("UTF-8")]
    );
    result.assert_empty();
}

#[tokio::test]
async fn a_failed_sign_in_check_is_an_error_and_skips_the_lookup() {
    let fixture = Fixture::new();
    let cases = [
        (exit1(SIGN_IN), "source_failed", "acli jira auth status"),
        (
            refused_by(
                SIGN_IN,
                CliErrorCode::SourceTimeout,
                "the command ran past its limit",
            ),
            "source_timeout",
            "didn't answer in time",
        ),
        (
            refused_by(
                SIGN_IN,
                CliErrorCode::RateLimited,
                "the source is backing off",
            ),
            "rate_limited",
            "backoff",
        ),
        (
            refused_by(SIGN_IN, CliErrorCode::BadArgs, "no slots"),
            "source_failed",
            "takes no slots",
        ),
        (
            refused_by(
                SIGN_IN,
                CliErrorCode::SourceFailed,
                "the command couldn't be started",
            ),
            "source_failed",
            "acli couldn't be started",
        ),
    ];
    for (answer, expected, phrase) in cases {
        let result = fixture
            .detail(
                detail_params(),
                selected_issue("PROJ-45"),
                vec![answer, json_answer(LOOKUP, &detail_view("PROJ-45"))],
            )
            .await;
        assert_eq!(result.calls, [sign_in_call()], "{expected}");
        let (source, code, message) = result.error();
        assert_eq!((source.as_str(), code.as_str()), (SIGN_IN, expected));
        assert!(message.contains(phrase), "{message}");
        assert!(
            message.contains("PROJ-45") || expected == "source_failed",
            "{message}"
        );
    }
}

#[tokio::test]
async fn other_lookup_failures_are_errors() {
    let fixture = Fixture::new();
    let cases = [
        (
            refused_by(
                LOOKUP,
                CliErrorCode::SourceTimeout,
                "the command ran past its limit",
            ),
            "source_timeout",
            "didn't answer in time",
        ),
        (
            refused_by(
                LOOKUP,
                CliErrorCode::RateLimited,
                "the source is backing off",
            ),
            "rate_limited",
            "waits out its backoff",
        ),
        (
            refused_by(
                LOOKUP,
                CliErrorCode::BadArgs,
                "key doesn't match its pattern",
            ),
            "source_failed",
            "refused the work item key",
        ),
        (
            refused_by(
                LOOKUP,
                CliErrorCode::SourceFailed,
                "the command couldn't be started",
            ),
            "source_failed",
            "acli couldn't be started",
        ),
        (
            exit_with(LOOKUP, 2),
            "source_failed",
            "acli couldn't read PROJ-45",
        ),
        (
            refused_by(
                LOOKUP,
                CliErrorCode::SourceFailed,
                "the output isn't valid JSON",
            ),
            "source_failed",
            "acli couldn't read PROJ-45",
        ),
    ];
    for (answer, expected, phrase) in cases {
        let result = fixture
            .detail(
                detail_params(),
                selected_issue("PROJ-45"),
                vec![auth_ok(), answer],
            )
            .await;
        assert_eq!(
            result.calls,
            [sign_in_call(), lookup_call("PROJ-45")],
            "{expected}"
        );
        let (source, code, message) = result.error();
        assert_eq!((source.as_str(), code.as_str()), (LOOKUP, expected));
        assert!(message.contains(phrase), "{message}");
    }
}

#[tokio::test]
async fn a_selected_issue_of_another_site_or_backend_shows_empty() {
    let fixture = Fixture::new();
    let refs = [
        json!({"backend": "jira", "site": "other.atlassian.net", "scope": "PROJ", "id": "PROJ-45"}),
        json!({"backend": "github", "site": "github.com", "scope": "acme/widgets", "id": "45"}),
        json!({"backend": "linear", "site": SITE, "scope": "PROJ", "id": "PROJ-45"}),
        json!({"backend": "jira", "site": SITE, "scope": "PROJ", "id": "proj-45"}),
        json!({"backend": "jira", "site": SITE, "scope": "PROJ", "id": "PROJ-0"}),
        json!({"backend": "jira", "site": SITE, "scope": "OPS", "id": "PROJ-45"}),
        json!("PROJ-45"),
    ];
    for value in refs {
        let selection = selection(&[("selected_issue", &value)], Some("selected_issue"));
        let result = fixture
            .detail(detail_params(), Some(selection), vec![])
            .await;
        assert!(result.calls.is_empty(), "{value}");
        result.assert_empty();
    }
    // The site is compared without regard to ASCII case, as a ref's site is.
    let mut value = issue_ref("PROJ-45");
    value["site"] = json!("ACME.atlassian.net");
    let selection = selection(&[("selected_issue", &value)], Some("selected_issue"));
    let result = fixture
        .detail(
            detail_params(),
            Some(selection),
            vec![auth_ok(), json_answer(LOOKUP, &detail_view("PROJ-45"))],
        )
        .await;
    assert_eq!(result.calls, [sign_in_call(), lookup_call("PROJ-45")]);
}

/// A folder check that accepts every space.
struct AnyDir;

impl ProjectDirs for AnyDir {
    fn check_dir(&self, _: &SpaceId, _: &str) -> Result<(), DirRefusal> {
        Ok(())
    }

    fn is_checked_out(&self, _checkout: &Checkout) -> bool {
        true
    }
}

/// When a test fails inside a thread scope, moves the fake clock past every deadline so the
/// callers still blocked leave: a broken behaviour fails the test and never hangs the binary.
struct Unstick<'a>(&'a FakeMonotonic, &'a SourceBroker);

impl Drop for Unstick<'_> {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.set(u64::MAX);
            self.1.recheck();
        }
    }
}

/// The real broker over the README's allowlist and a fake process runner: acli and gh are
/// never started.
struct BrokerRig {
    broker: Arc<SourceBroker>,
    runner: Arc<FakeSourceRunner>,
    clock: Arc<FakeMonotonic>,
    fixture: Fixture,
    runtime: tokio::runtime::Runtime,
}

impl BrokerRig {
    fn new() -> Self {
        let runner = Arc::new(FakeSourceRunner::new());
        let clock = Arc::new(FakeMonotonic::new(0));
        let broker = Arc::new(SourceBroker::new(SourceParts {
            settings: Arc::new(FixedSettings::loaded(&approve_all(&readme_settings()))),
            runner: runner.clone(),
            mcp_runner: Arc::new(NoMcpRunner),
            dirs: Arc::new(AnyDir),
            clock: clock.clone(),
            wall: Arc::new(FakeWallClock::new(NOW)),
        }));
        let sources: Arc<dyn CliSources> = broker.clone();
        Self {
            broker,
            runner,
            clock,
            fixture: Fixture::over(Arc::new(Scripted::default()), sources),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        }
    }

    /// A run of the detail panel with `selection`, whose commands end as `ends` says, one after
    /// the other. It checks each start as it comes, so a run that starts fewer or more
    /// commands than `ends` has fails.
    fn run(&self, selection: Option<SelectionContext>, ends: Vec<CommandEnd>) -> Executed {
        let first = self.runner.starts();
        let count = ends.len();
        let result = thread::scope(|scope| {
            let _unstick = Unstick(&self.clock, &self.broker);
            let handle = scope.spawn(|| {
                self.runtime
                    .block_on(self.fixture.detail_run(detail_params(), selection, true))
            });
            for (i, end) in ends.into_iter().enumerate() {
                assert!(self.runner.wait_for_starts(first + i + 1));
                self.runner.finish(first + i, end);
            }
            handle.join().unwrap()
        });
        assert_eq!(
            self.runner.starts(),
            first + count,
            "the commands the run started"
        );
        result
    }

    fn lookup(&self, key: &str) -> Executed {
        self.run(
            selected_issue(key),
            vec![
                CommandEnd::Exited {
                    stdout: b"\xE2\x9C\x93 Authenticated".to_vec(),
                },
                CommandEnd::Failed(CommandFailure::Status(1)),
            ],
        )
    }
}

fn exited(value: &Value) -> CommandEnd {
    CommandEnd::Exited {
        stdout: value.to_string().into_bytes(),
    }
}

fn signed_in() -> CommandEnd {
    CommandEnd::Exited {
        stdout: "✓ Authenticated".as_bytes().to_vec(),
    }
}

/// AC4 and AC7 through the real broker: a key the site doesn't hold shows empty on every refresh
/// and every quick re-selection, and a failing check or a timed-out lookup still backs off.
#[test]
fn a_key_the_site_does_not_hold_stays_empty_across_refreshes_and_reselection() {
    let rig = BrokerRig::new();

    for i in 0..12 {
        rig.clock.set(i * 60_000);
        let result = rig.lookup("PROJ-404");
        result.assert_empty();
        assert_eq!(
            result.valid().outcome(),
            ResultOutcome::Complete,
            "refresh {i}"
        );
    }

    // Quick re-selection: the same instant, so no backoff has elapsed.
    for _ in 0..3 {
        rig.lookup("PROJ-404").assert_empty();
    }

    // Switching between a held key and a missing one at the same instant.
    let held = || {
        rig.run(
            selected_issue("PROJ-45"),
            vec![signed_in(), exited(&detail_view("PROJ-45"))],
        )
    };
    assert_eq!(held().record()["issue"]["ref"]["id"], "PROJ-45");
    rig.lookup("PROJ-404").assert_empty();
    assert_eq!(held().record()["issue"]["ref"]["id"], "PROJ-45");

    // An issue and then a pull request at the same instant: the panel shows what was selected last.
    let both = |last: &str| {
        let issue = issue_ref("PROJ-45");
        let pr = pr_ref("acme/widgets", "7");
        selection(
            &[("selected_issue", &issue), ("selected_pr", &pr)],
            Some(last),
        )
    };
    let from_pr = rig.run(
        Some(both("selected_pr")),
        vec![
            exited(&json!({"number": 7, "title": "OPS-7 fix", "headRefName": "x", "body": ""})),
            signed_in(),
            exited(&detail_view("OPS-7")),
        ],
    );
    assert_eq!(from_pr.record()["issue"]["ref"]["id"], "OPS-7");
    let from_issue = rig.run(
        Some(both("selected_issue")),
        vec![signed_in(), exited(&detail_view("PROJ-45"))],
    );
    assert_eq!(from_issue.record()["issue"]["ref"]["id"], "PROJ-45");

    // Failures that aren't a not-found exit still back off.
    rig.clock.set(20 * 60_000);
    let result = rig.run(
        selected_issue("PROJ-45"),
        vec![CommandEnd::Failed(CommandFailure::Status(1))],
    );
    let (source, code, _) = result.error();
    assert_eq!((source.as_str(), code.as_str()), (SIGN_IN, "source_failed"));
    let result = rig.run(selected_issue("PROJ-45"), vec![]);
    let (source, code, _) = result.error();
    assert_eq!((source.as_str(), code.as_str()), (SIGN_IN, "rate_limited"));

    rig.clock.set(20 * 60_000 + 11_000);
    let result = rig.run(
        selected_issue("PROJ-45"),
        vec![signed_in(), CommandEnd::TimedOut],
    );
    let (source, code, _) = result.error();
    assert_eq!((source.as_str(), code.as_str()), (LOOKUP, "source_timeout"));
    let result = rig.run(selected_issue("PROJ-45"), vec![signed_in()]);
    let (source, code, _) = result.error();
    assert_eq!((source.as_str(), code.as_str()), (LOOKUP, "rate_limited"));
}

#[tokio::test]
async fn with_last_null_and_both_keys_the_issue_shows() {
    let fixture = Fixture::new();
    let issue = issue_ref("PROJ-45");
    let pr = pr_ref("acme/widgets", "7");
    let result = fixture
        .detail(
            detail_params(),
            Some(selection(
                &[("selected_issue", &issue), ("selected_pr", &pr)],
                None,
            )),
            vec![auth_ok(), json_answer(LOOKUP, &detail_view("PROJ-45"))],
        )
        .await;
    assert_eq!(result.calls, [sign_in_call(), lookup_call("PROJ-45")]);
    assert_eq!(result.record()["issue"]["ref"]["id"], "PROJ-45");

    // The first held key is followed whatever it holds: there is no fall-through to the other.
    let github_issue =
        json!({"backend": "github", "site": "github.com", "scope": "acme/widgets", "id": "5"});
    let result = fixture
        .detail(
            detail_params(),
            Some(selection(
                &[("selected_issue", &github_issue), ("selected_pr", &pr)],
                None,
            )),
            vec![gh_pr("PROJ-45", "x", None)],
        )
        .await;
    assert!(result.calls.is_empty());
    result.assert_empty();

    let result = fixture
        .detail(
            detail_params(),
            Some(selection(&[("selected_pr", &pr)], None)),
            vec![
                gh_pr("PROJ-45", "x", None),
                auth_ok(),
                json_answer(LOOKUP, &detail_view("PROJ-45")),
            ],
        )
        .await;
    assert_eq!(
        result.calls,
        [pr_call(), sign_in_call(), lookup_call("PROJ-45")]
    );
}

#[tokio::test]
async fn after_the_pr_is_cleared_the_issue_shows() {
    let fixture = Fixture::new();
    let issue = issue_ref("PROJ-45");
    let pr = pr_ref("acme/widgets", "7");
    let result = fixture
        .detail(
            detail_params(),
            Some(selection(
                &[("selected_issue", &issue), ("selected_pr", &pr)],
                Some("selected_pr"),
            )),
            vec![
                gh_pr("OPS-7 fix", "x", None),
                auth_ok(),
                json_answer(LOOKUP, &detail_view("OPS-7")),
            ],
        )
        .await;
    assert_eq!(result.record()["issue"]["ref"]["id"], "OPS-7");

    let result = fixture
        .detail(
            detail_params(),
            Some(selection(
                &[("selected_issue", &issue)],
                Some("selected_issue"),
            )),
            vec![auth_ok(), json_answer(LOOKUP, &detail_view("PROJ-45"))],
        )
        .await;
    assert_eq!(result.calls, [sign_in_call(), lookup_call("PROJ-45")]);
    assert_eq!(result.record()["issue"]["ref"]["id"], "PROJ-45");
}

#[tokio::test]
async fn a_click_on_an_issue_after_a_pr_and_back_switches_the_issue() {
    let fixture = Fixture::new();
    let issue = issue_ref("PROJ-45");
    let pr = pr_ref("acme/widgets", "7");
    for (last, shows) in [
        ("selected_pr", "OPS-7"),
        ("selected_issue", "PROJ-45"),
        ("selected_pr", "OPS-7"),
    ] {
        let mut answers = vec![];
        if last == "selected_pr" {
            answers.push(gh_pr("OPS-7 fix", "x", None));
        }
        answers.push(auth_ok());
        answers.push(json_answer(LOOKUP, &detail_view(shows)));
        let result = fixture
            .detail(
                detail_params(),
                Some(selection(
                    &[("selected_issue", &issue), ("selected_pr", &pr)],
                    Some(last),
                )),
                answers,
            )
            .await;
        assert_eq!(result.record()["issue"]["ref"]["id"], shows, "{last}");
    }
}

#[tokio::test]
async fn without_a_selection_snapshot_the_detail_is_empty() {
    let result = Fixture::new()
        .detail(detail_params(), None, vec![auth_ok()])
        .await;
    assert!(result.calls.is_empty());
    result.assert_empty();

    let issue = issue_ref("PROJ-45");
    for last in [Some("selected_pr"), Some("elsewhere")] {
        let result = Fixture::new()
            .detail(
                detail_params(),
                Some(selection(&[("selected_issue", &issue)], last)),
                vec![auth_ok()],
            )
            .await;
        assert!(result.calls.is_empty(), "{last:?}");
        result.assert_empty();
    }
}

#[tokio::test]
async fn detail_params_are_checked_again() {
    let fixture = Fixture::new();
    for params in [
        json!({}),
        json!({"site": null}),
        json!({"site": "ACME.atlassian.net"}),
        json!({"site": SITE, "project": "ABCDEFGHIJK"}),
        json!({"site": SITE, "project": null}),
        json!({"site": SITE, "project": "proj"}),
    ] {
        let result = fixture
            .detail_raw(
                params.clone(),
                selected_issue("PROJ-45"),
                vec![auth_ok(), json_answer(LOOKUP, &detail_view("PROJ-45"))],
            )
            .await;
        assert!(result.calls.is_empty(), "{params}");
        let (source, code, message) = result.error();
        assert_eq!(
            (source.as_str(), code.as_str()),
            (LOOKUP, "source_failed"),
            "{params}"
        );
        assert!(message.contains("site or project"), "{message}");
    }
}

#[tokio::test]
async fn an_unapproved_detail_source_fails_the_run_with_not_approved() {
    let fixture = Fixture::new();
    let cases = [
        (selected_issue("PROJ-45"), vec![CliAnswer::denied()]),
        (
            selected_issue("PROJ-45"),
            vec![auth_ok(), CliAnswer::denied()],
        ),
        (selected_pr(), vec![CliAnswer::denied()]),
    ];
    for (selection, answers) in cases {
        let result = fixture.detail(detail_params(), selection, answers).await;
        assert_failure(&result, RunErrorCode::NotApproved);
    }
}

// --- Packaging.

#[test]
fn the_issue_detail_panel_type_follows_both_keys() {
    let manifest = manifest();
    let panel = &manifest.panels[DETAIL];
    assert_eq!(panel.title, "Issue detail");
    assert_eq!(
        panel.kind.as_ref().unwrap().to_string(),
        "combine@1/issue-detail"
    );
    let reads: Vec<String> = panel
        .reads
        .as_ref()
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(reads, ["combine@1/issue-list", "combine@1/pr-list"]);
    assert_eq!(panel.loader, DETAIL_LOADER);
    assert_eq!(panel.refresh, RefreshPolicy::Interval { secs: 60 });
    assert!(panel.produces.is_none() && panel.columns.is_none() && panel.paging.is_none());
    let required: Vec<&str> = panel.params.required.iter().map(String::as_str).collect();
    assert_eq!(required, ["site"]);
    let names: Vec<&str> = panel.params.properties.keys().map(String::as_str).collect();
    assert_eq!(names, ["project", "site"]);
    for (name, setting) in [("project", "jira.project"), ("site", "jira.site")] {
        let list = param(&manifest, name);
        let detail = manifest.panels[DETAIL].params.properties[name].clone();
        assert_eq!(detail.setting.as_deref(), Some(setting), "{name}");
        assert_eq!(detail.pattern, list.pattern, "{name}");
        assert_eq!(detail.max_length, list.max_length, "{name}");
        assert_eq!(detail.kind, ParamKind::String, "{name}");
        assert!(detail.default.is_none(), "{name}");
    }

    let fixture = Fixture::new();
    let (resolved, kinds) = fixture.resolve_ref(&format!("jira@2/{DETAIL}")).unwrap();
    assert_eq!(resolved.panel_type.loader, DETAIL_LOADER);
    let keys: Vec<&str> = kinds
        .reads
        .iter()
        .map(|read| match read {
            ManifestRead::Reference { key, .. } => key.as_str(),
            ManifestRead::Default { .. } => panic!("the reads are explicit"),
        })
        .collect();
    assert_eq!(keys, ["selected_issue", "selected_pr"]);
    assert_eq!(
        kinds.filled.unwrap().record_type_name(),
        "combine/issue_detail@1"
    );
}

/// The detail loader's own checks are the manifest's patterns, as the list loader's are.
#[test]
fn the_detail_loader_checks_the_manifests_patterns() {
    let manifest = manifest();
    let loader = file_text(DETAIL_LOADER);
    let detail = &manifest.panels[DETAIL].params.properties;
    for (name, constant) in [("project", "PROJECT"), ("site", "SITE")] {
        let pattern = detail[name].pattern.as_ref().unwrap().text.clone();
        let max = detail[name].max_length.unwrap();
        for line in [
            format!("const {constant} = /{pattern}/;"),
            format!("const {constant}_MAX = {max};"),
        ] {
            assert!(loader.contains(&line), "the detail loader has {line}");
        }
    }
}

fn words_of(entry: &CliEntry) -> Vec<String> {
    entry
        .args
        .iter()
        .map(|word| match word {
            ArgWord::Literal(text) => text.clone(),
            ArgWord::Slot(name) => format!("{{{name}}}"),
        })
        .collect()
}

const DETAIL_FIELDS: &str = "summary,status,assignee,priority,labels,description,comment,updated";

#[test]
fn the_issue_detail_entry_takes_one_key() {
    let entry = readme_entry_by(LOOKUP);
    let words = [
        "jira",
        "workitem",
        "view",
        "{key}",
        "--fields",
        DETAIL_FIELDS,
        "--json",
    ];
    assert_eq!(words_of(&entry), words);
    assert_eq!(entry.program, "/opt/homebrew/bin/acli");
    assert_eq!(entry.output, Some(OutputFormat::Json));
    assert_eq!(entry.timeout_ms, Some(8_000));
    assert_eq!(entry.ttl_ms, Some(0));
    assert!(entry.env.is_empty());
    assert_eq!(
        entry.not_found,
        Some(NotFoundExit {
            status: 1,
            check: SIGN_IN.to_owned()
        })
    );
    let names: BTreeSet<&str> = entry.slots.keys().map(String::as_str).collect();
    assert_eq!(names, BTreeSet::from(["key"]));

    let resolves = |slots: &Value| entry.resolve(Some(&slots.to_string()));
    for key in ["PROJ-45", "AB_-1", "ABCDEFGHIJ-1234567890123456"] {
        let argv = resolves(&json!({ "key": key })).unwrap();
        let expected: Vec<String> = words
            .iter()
            .map(|word| if *word == "{key}" { key } else { word }.to_owned())
            .collect();
        assert_eq!(argv, expected);
    }
    let long_number = format!("PROJ-{}", "1".repeat(17));
    for bad in [
        "proj-45",
        "PROJ-0",
        "PROJ-045",
        "-PROJ-1",
        "PROJ-1 PROJ-2",
        "PROJ-1,PROJ-2",
        "PROJ-1\n",
        "--json",
        "A-1",
        "ABCDEFGHIJK-1",
        long_number.as_str(),
        "",
    ] {
        assert!(resolves(&json!({ "key": bad })).is_err(), "{bad:?}");
    }
    assert!(resolves(&json!({})).is_err(), "a missing slot");
    assert!(resolves(&json!({"key": 45})).is_err(), "a number");
}

#[test]
fn the_pr_view_entry_takes_a_number_and_a_github_com_repo() {
    let entry = readme_entry_by(PR_READ);
    assert_eq!(
        words_of(&entry),
        [
            "pr",
            "view",
            "{number}",
            "--json",
            "number,title,headRefName,body",
            "--repo",
            "{repo}"
        ]
    );
    assert_eq!(entry.program, "/opt/homebrew/bin/gh");
    assert_eq!(entry.output, Some(OutputFormat::Json));
    assert_eq!(entry.timeout_ms, Some(8_000));
    assert_eq!(entry.ttl_ms, Some(0));
    assert!(entry.env.is_empty() && entry.not_found.is_none());
    assert_eq!(
        entry.slots["number"],
        Slot::Integer {
            min: 1,
            max: 2_147_483_647
        }
    );
    let resolves = |number: Value, repo: &str| {
        entry.resolve(Some(&json!({"number": number, "repo": repo}).to_string()))
    };
    let argv = resolves(json!(7), "github.com/acme/widgets").unwrap();
    assert_eq!(argv[2], "7");
    assert_eq!(argv[6], "github.com/acme/widgets");
    for repo in [
        "github.com/a/.github",
        "github.com/a-b/x_y.z",
        "github.com/a/..b",
    ] {
        assert!(resolves(json!(1), repo).is_ok(), "{repo}");
    }
    for repo in [
        "acme/widgets",
        "ghe.example.com/acme/widgets",
        "github.com/acme",
        "github.com/acme/widgets/x",
        "github.com/-acme/widgets",
        "github.com/acme/widgets --web",
        "github.com/acme/widgets\n",
    ] {
        assert!(resolves(json!(1), repo).is_err(), "{repo:?}");
    }
    for number in [json!(0), json!(2_147_483_648_u64), json!("7"), json!(1.5)] {
        assert!(
            resolves(number.clone(), "github.com/acme/widgets").is_err(),
            "{number}"
        );
    }
}

#[test]
fn the_auth_status_entry_takes_no_slots() {
    let entry = readme_entry_by(SIGN_IN);
    assert_eq!(words_of(&entry), ["jira", "auth", "status"]);
    assert!(entry.slots.is_empty());
    assert_eq!(entry.program, "/opt/homebrew/bin/acli");
    assert_eq!(entry.output, Some(OutputFormat::Text));
    assert_eq!(entry.timeout_ms, Some(8_000));
    assert_eq!(entry.ttl_ms, Some(0));
    assert!(entry.env.is_empty() && entry.not_found.is_none());
    assert_eq!(entry.resolve(None).unwrap(), ["jira", "auth", "status"]);
    assert!(entry.resolve(Some(r#"{"x":"y"}"#)).is_err());
}

#[test]
fn the_readme_lists_the_hand_check() {
    let readme = file_text("README.md");
    let (_, section) = readme
        .split_once("## Check the commands by hand")
        .expect("the README has the hand check");
    let section = section.split_once("\n## ").map_or(section, |(s, _)| s);
    assert!(section.contains("acli jira auth status"));
    let fields = words_of(&readme_entry_by(LOOKUP))
        .into_iter()
        .skip_while(|word| word != "--fields")
        .nth(1)
        .unwrap();
    let view_lines: Vec<&str> = section
        .lines()
        .filter(|line| line.contains("workitem view"))
        .collect();
    assert_eq!(view_lines.len(), 2);
    for line in view_lines {
        assert!(
            line.contains(&format!(" --fields {fields} --json;")),
            "{line}"
        );
    }
    let pr_line = section
        .lines()
        .find(|line| line.contains("gh pr view"))
        .expect("a gh pr view line");
    assert!(pr_line.contains("--json number,title,headRefName,body"));
}

#[test]
fn the_readme_has_upgrade_notes_from_2_0_0_to_2_1_0() {
    let readme = file_text("README.md");
    let (_, upgrade) = readme
        .split_once("## Upgrading from 2.0.0 to 2.1.0")
        .expect("the README has the 2.1.0 notes");
    let section = upgrade.split_once("\n## ").map_or(upgrade, |(s, _)| s);
    for needle in [
        "`jira-issue-detail`",
        "`jira-auth-status`",
        "`jira-pr-view`",
        "combine approvals approve jira-issue-detail",
        "combine approvals approve jira-auth-status",
        "combine approvals approve jira-pr-view",
        "`not_found`",
        "Check the commands by hand",
        "combine plugin install plugins/jira",
        "`2.1.0`",
        "`.workspace/plugins.lock.json`",
        "`lockfile_mismatch`",
        "Review and approve",
        "`jira@2/issue-detail`",
    ] {
        assert!(section.contains(needle), "the notes have {needle}");
    }
    assert!(!section.contains("```json"));
    assert!(
        readme.find("## Upgrading from 2.0.0 to 2.1.0").unwrap()
            < readme.find("## Upgrading to 2.0.0").unwrap()
    );
}

/// The README's pair: removing the check while keeping the entry that names it makes the whole
/// file invalid, which is why the README says to keep, merge or remove them together.
#[test]
fn the_not_found_entry_needs_its_check_in_the_same_file() {
    let mut settings: Value = serde_json::from_str(&readme_settings()).unwrap();
    let entries = settings["cli"].as_array_mut().unwrap();
    entries.retain(|entry| entry["label"] != SIGN_IN);
    let refused = parse_host_settings(&settings.to_string()).unwrap_err();
    assert!(
        refused
            .detail
            .contains("not_found.check must name another run entry"),
        "{}",
        refused.detail
    );
    let entries = settings["cli"].as_array_mut().unwrap();
    entries.retain(|entry| entry["label"] != LOOKUP);
    assert!(parse_host_settings(&settings.to_string()).is_ok());
}

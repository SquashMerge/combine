//! The execution manifest, its canonical text and hash, and the trust lookups.

use std::collections::BTreeMap;
use std::sync::Arc;

use combined::core::{
    agent_approval, resolve, resolve_params, ExecutionManifest, LockInput, ParamLevel,
    ResolvedParam, SettingsInput, TrustView, VALUE_DERIVE_CANDIDATES_MAX,
};
use combined::model::{
    check_loader_files, parse_plugin_manifest, parse_space_settings, plugin_hash, ApprovedPlugin,
    ManifestApproval, Origin, PluginInstall, PluginRef, Release, Scope, TrustFile, ValueApproval,
};
use combined::ports::LoadedPlugin;
use serde_json::{json, Value};

type Edit = Box<dyn Fn(&mut ExecutionManifest)>;
type InputEdit = Box<dyn Fn(&mut Inputs)>;

fn manifest() -> ExecutionManifest {
    ExecutionManifest {
        space: "/work/p".into(),
        plugin_name: "jira".into(),
        plugin_release: Release {
            major: 1,
            minor: 2,
            patch: 0,
        },
        scope: Scope::Host,
        plugin_hash: "a".repeat(64),
        panel_type: "issue-list".into(),
        capabilities: vec!["jira-search".into()],
        paging: Some(("snapshot".into(), "/ref".into())),
        params: BTreeMap::from([
            ("jql".to_owned(), json!("statusCategory != Done")),
            ("limit".to_owned(), json!(100)),
            ("project".to_owned(), json!("PROJ")),
        ]),
        settings: BTreeMap::from([("jira.project".to_owned(), json!("PROJ"))]),
    }
}

#[test]
fn the_manifest_is_canonical_json_with_a_pinned_hash() {
    let text = format!(
        "{{\"capabilities\":{{\"cli\":[\"jira-search\"]}},\"paging\":{{\"key\":\"/ref\",\"mode\":\"snapshot\"}},\"panel_type\":\"issue-list\",\"params\":{{\"jql\":\"statusCategory != Done\",\"limit\":100,\"project\":\"PROJ\"}},\"plugin\":{{\"hash\":\"{}\",\"name\":\"jira\",\"release\":\"1.2.0\",\"scope\":\"host\"}},\"selection\":null,\"settings\":{{\"jira.project\":\"PROJ\"}},\"space\":\"/work/p\",\"version\":1}}",
        "a".repeat(64)
    );
    assert_eq!(manifest().canonical_json(), text);
    // Pinned: a change to the canonical form changes every approval on every host.
    assert_eq!(
        manifest().manifest_hash(),
        "e68ac72c165a553e11a7aa8b15aa6286b2ceaeb44297a5e5cb3cf41a40de6e98"
    );
    assert_eq!(manifest().manifest_hash(), sha256_hex(text.as_bytes()));
    assert_eq!(manifest().manifest_hash().len(), 64);
    let mut bare = manifest();
    bare.paging = None;
    bare.capabilities.clear();
    bare.params.clear();
    bare.settings.clear();
    assert_eq!(
        bare.canonical_json(),
        format!("{{\"capabilities\":{{\"cli\":[]}},\"paging\":null,\"panel_type\":\"issue-list\",\"params\":{{}},\"plugin\":{{\"hash\":\"{}\",\"name\":\"jira\",\"release\":\"1.2.0\",\"scope\":\"host\"}},\"selection\":null,\"settings\":{{}},\"space\":\"/work/p\",\"version\":1}}", "a".repeat(64))
    );
    // Text that needs escaping is escaped.
    let mut quoted = manifest();
    quoted.space = "/w\"x".into();
    assert!(quoted.canonical_json().contains("\"space\":\"/w\\\"x\""));
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn every_input_changes_the_hash() {
    let base = manifest();
    let edits: Vec<(&str, Edit)> = vec![
        (
            "loader file or another plugin file (the plugin hash)",
            Box::new(|m| m.plugin_hash = "b".repeat(64)),
        ),
        (
            "a capability",
            Box::new(|m| m.capabilities.push("gh".into())),
        ),
        ("release", Box::new(|m| m.plugin_release.patch = 1)),
        (
            "scope",
            Box::new(|m| m.scope = Scope::Project("/work/p".into())),
        ),
        ("plugin name", Box::new(|m| m.plugin_name = "jira2".into())),
        ("panel type", Box::new(|m| m.panel_type = "other".into())),
        (
            "a panel value",
            Box::new(|m| {
                m.params.insert("limit".into(), json!(101));
            }),
        ),
        (
            "a new param",
            Box::new(|m| {
                m.params.insert("extra".into(), json!(true));
            }),
        ),
        (
            "a setting value",
            Box::new(|m| {
                m.settings.insert("jira.project".into(), json!("OTHER"));
            }),
        ),
        ("space", Box::new(|m| m.space = "/work/q".into())),
        (
            "paging mode",
            Box::new(|m| m.paging = Some(("append".into(), "/ref".into()))),
        ),
        (
            "paging key",
            Box::new(|m| m.paging = Some(("snapshot".into(), "/key".into()))),
        ),
        ("no paging", Box::new(|m| m.paging = None)),
    ];
    let mut seen = vec![base.manifest_hash()];
    for (what, edit) in edits {
        let mut changed = base.clone();
        edit(&mut changed);
        let hash = changed.manifest_hash();
        assert!(!seen.contains(&hash), "{what} left the hash as it was");
        seen.push(hash);
    }
}

/// Every input of a plugin panel's evaluation, as the pipeline takes them.
#[derive(Clone)]
struct Inputs {
    loader: &'static str,
    helper: &'static str,
    capabilities: Vec<&'static str>,
    release: &'static str,
    scope: Scope,
    panel_type: &'static str,
    limit: i64,
    setting: &'static str,
    space: &'static str,
    paging: (&'static str, &'static str),
}

fn inputs() -> Inputs {
    Inputs {
        loader: "export default async () => [];",
        helper: "export const x = 1;",
        capabilities: vec!["jira-search"],
        release: "1.2.0",
        scope: Scope::Host,
        panel_type: "issue-list",
        limit: 100,
        setting: "PROJ",
        space: "/work/p",
        paging: ("snapshot", "/ref"),
    }
}

/// Plugin files, then the plugin hash, the parse, the approved copy, `resolve`, `resolve_params`
/// and `from_resolution`, as the daemon runs them. Returns the plugin hash too.
fn evaluate(inputs: &Inputs) -> (ExecutionManifest, String) {
    let panel = |title: &str| {
        json!({
            "title": title, "produces": "combine/issue@1", "min_minor": 0,
            "loader": "panels/issue-list/loader.js",
            "refresh": { "interval_secs": 120 },
            "paging": { "mode": inputs.paging.0, "key": inputs.paging.1 },
            "params": { "type": "object", "additionalProperties": false, "required": ["project"],
                "properties": {
                    "project": { "type": "string", "title": "Jira project",
                        "pattern": "^[A-Z][A-Z0-9_]{0,31}$", "x-combine-setting": "jira.project" },
                    "jql": { "type": "string", "maxLength": 1024, "default": "statusCategory != Done" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 100 } } }
        })
    };
    let plugin_json = json!({
        "version": 1, "name": "jira", "release": inputs.release, "description": "Jira issues",
        "capabilities": { "cli": inputs.capabilities },
        "panels": { "issue-list": panel("Issues"), "other": panel("Other") }
    })
    .to_string();
    let files: Vec<(&str, &[u8])> = vec![
        ("plugin.json", plugin_json.as_bytes()),
        ("panels/issue-list/loader.js", inputs.loader.as_bytes()),
        ("panels/issue-list/helper.js", inputs.helper.as_bytes()),
    ];
    let hash = plugin_hash(&files);
    let manifest = parse_plugin_manifest(plugin_json.as_bytes()).unwrap();
    check_loader_files(&manifest, &files).unwrap();
    let loaders = BTreeMap::from([(
        "panels/issue-list/loader.js".to_owned(),
        Arc::<str>::from(inputs.loader),
    )]);
    let plugins = vec![LoadedPlugin {
        install: PluginInstall {
            scope: inputs.scope.clone(),
            name: "jira".into(),
            release: Release::parse(inputs.release).unwrap(),
            hash: hash.clone(),
            at_ms: 1,
        },
        approved: Ok(Arc::new(ApprovedPlugin {
            manifest,
            hash: hash.clone(),
            loaders,
            kinds: BTreeMap::new(),
        })),
    }];
    let reference = PluginRef::parse(&format!("jira@1/{}", inputs.panel_type)).unwrap();
    let resolved = resolve(&reference, inputs.space, &plugins, &LockInput::Missing).unwrap();
    let settings = parse_space_settings(
        json!({ "version": 1, "settings": { "jira.project": inputs.setting } })
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let panel_params = BTreeMap::from([("limit".to_owned(), json!(inputs.limit))]);
    let resolution = resolve_params(
        &resolved.panel_type.params,
        &panel_params,
        SettingsInput::Loaded(&settings),
    )
    .unwrap();
    (
        ExecutionManifest::from_resolution(inputs.space, &resolved, &resolution),
        hash,
    )
}

#[test]
fn the_manifest_built_from_the_real_pipeline_is_canonical_and_pinned() {
    let (manifest, hash) = evaluate(&inputs());
    assert_eq!(hash.len(), 64);
    let expected = format!(
        "{{\"capabilities\":{{\"cli\":[\"jira-search\"]}},\"paging\":{{\"key\":\"/ref\",\"mode\":\"snapshot\"}},\"panel_type\":\"issue-list\",\"params\":{{\"jql\":\"statusCategory != Done\",\"limit\":100,\"project\":\"PROJ\"}},\"plugin\":{{\"hash\":\"{hash}\",\"name\":\"jira\",\"release\":\"1.2.0\",\"scope\":\"host\"}},\"selection\":null,\"settings\":{{\"jira.project\":\"PROJ\"}},\"space\":\"/work/p\",\"version\":1}}"
    );
    assert_eq!(manifest.canonical_json(), expected);
    assert_eq!(manifest.manifest_hash(), sha256_hex(expected.as_bytes()));
    // The same plugin files hash the same, whatever else changes.
    assert_eq!(evaluate(&inputs()).0, manifest);
}

#[test]
fn every_pipeline_input_changes_the_hash_and_title_placement_and_id_dont() {
    let base = inputs();
    let edits: Vec<(&str, InputEdit)> = vec![
        (
            "the loader file",
            Box::new(|i| i.loader = "export default async () => [1];"),
        ),
        (
            "another plugin file",
            Box::new(|i| i.helper = "export const x = 2;"),
        ),
        ("a capability", Box::new(|i| i.capabilities.push("gh"))),
        ("the release", Box::new(|i| i.release = "1.3.0")),
        (
            "the install scope",
            Box::new(|i| i.scope = Scope::Project("/work/p".into())),
        ),
        ("the panel type", Box::new(|i| i.panel_type = "other")),
        ("a panel value", Box::new(|i| i.limit = 101)),
        ("a setting value", Box::new(|i| i.setting = "OTHER")),
        ("the space", Box::new(|i| i.space = "/work/q")),
        (
            "the paging mode",
            Box::new(|i| i.paging = ("append", "/ref")),
        ),
        (
            "the paging key",
            Box::new(|i| i.paging = ("snapshot", "/key")),
        ),
    ];
    let mut seen = vec![evaluate(&base).0.manifest_hash()];
    for (what, edit) in edits {
        let mut changed = base.clone();
        edit(&mut changed);
        let hash = evaluate(&changed).0.manifest_hash();
        assert!(!seen.contains(&hash), "{what} left the hash as it was");
        seen.push(hash);
    }
    // The panel types differ in title only, so a title is outside the manifest: the two
    // manifests differ in nothing but the panel type's name.
    let (issue, _) = evaluate(&base);
    let mut other_inputs = base.clone();
    other_inputs.panel_type = "other";
    let (mut other, _) = evaluate(&other_inputs);
    assert_ne!(issue, other);
    other.panel_type = issue.panel_type.clone();
    assert_eq!(issue, other);
    let text = issue.canonical_json();
    for outside in ["title", "placement", "panel", "id", "columns", "x_axis"] {
        assert!(!text.contains(&format!("\"{outside}\"")), "{outside}");
    }
}

fn record(hash: &str, origin: Origin, space: &str, key: &str, value: Value) -> ManifestApproval {
    ManifestApproval {
        hash: hash.to_owned(),
        space: space.to_owned(),
        panel: "issues".into(),
        origin,
        at_ms: 1,
        settings: BTreeMap::from([(key.to_owned(), value)]),
    }
}

#[test]
fn approving_one_manifest_trusts_no_other() {
    let approved = manifest();
    let file = TrustFile::empty().with_approval(ManifestApproval {
        settings: approved.settings.clone(),
        ..record(
            &approved.manifest_hash(),
            Origin::User,
            "/work/p",
            "jira.project",
            json!("PROJ"),
        )
    });
    let overlay = BTreeMap::new();
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    assert_eq!(view.approval(&approved.manifest_hash()), Some(Origin::User));
    let mut other = manifest();
    other.params.insert("limit".into(), json!(101));
    assert_eq!(view.approval(&other.manifest_hash()), None);
    other = manifest();
    other.plugin_hash = "b".repeat(64);
    assert_eq!(view.approval(&other.manifest_hash()), None);
    assert_eq!(view.approval("nothing"), None);
}

#[test]
fn approval_lookup_and_approved_values() {
    let m = manifest();
    let file = TrustFile::empty()
        .with_approval(record(
            &"1".repeat(64),
            Origin::Agent,
            "/work/p",
            "jira.project",
            json!("PROJ"),
        ))
        .with_approval(record(
            &"2".repeat(64),
            Origin::User,
            "/other",
            "jira.project",
            json!("PROJ"),
        ));
    let mut overlay = BTreeMap::new();
    overlay.insert(
        "3".repeat(64),
        record(
            &"3".repeat(64),
            Origin::Agent,
            "/work/p",
            "jira.project",
            json!("PROJ"),
        ),
    );
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    // Agent records approve no value; another space's user record approves none here.
    assert!(!view.value_approved("/work/p", "jira.project", &json!("PROJ")));
    assert!(view.value_approved("/other", "jira.project", &json!("PROJ")));
    assert_eq!(view.unapproved_settings(&m), ["jira.project"]);
    assert_eq!(view.approval(&"3".repeat(64)), Some(Origin::Agent));
    assert_eq!(view.approval(&"1".repeat(64)), Some(Origin::Agent));
    assert_eq!(view.approval(&"2".repeat(64)), Some(Origin::User));

    let user = TrustFile::empty().with_approval(record(
        &"4".repeat(64),
        Origin::User,
        "/work/p",
        "jira.project",
        json!("PROJ"),
    ));
    let user_view = TrustView {
        file: &user,
        overlay: &overlay,
    };
    assert!(user_view.value_approved("/work/p", "jira.project", &json!("PROJ")));
    assert!(!user_view.value_approved("/work/p", "jira.project", &json!("OTHER")));
    assert!(!user_view.value_approved("/work/p", "jira.other", &json!("PROJ")));
    assert!(user_view.unapproved_settings(&m).is_empty());
    let mut two = m.clone();
    two.settings.insert("a.b".into(), json!(1));
    two.settings.insert("a.a".into(), json!(2));
    assert_eq!(user_view.unapproved_settings(&two), ["a.a", "a.b"]);
}

#[test]
fn an_agent_approval_needs_the_same_plugin_and_approved_values() {
    let m = manifest();
    let empty = TrustFile::empty();
    let overlay = BTreeMap::new();
    let none = TrustView {
        file: &empty,
        overlay: &overlay,
    };
    // The manifest read a setting value no user approved.
    assert!(agent_approval(&m, "issues", &"a".repeat(64), 5, &none).is_none());
    let mut plain = m.clone();
    plain.settings.clear();
    let made = agent_approval(&plain, "issues", &"a".repeat(64), 5, &none).unwrap();
    assert_eq!(made.origin, Origin::Agent);
    assert_eq!(
        (
            made.hash.as_str(),
            made.space.as_str(),
            made.panel.as_str(),
            made.at_ms
        ),
        (plain.manifest_hash().as_str(), "/work/p", "issues", 5)
    );
    // Another plugin hash than the one the create resolved.
    assert!(agent_approval(&plain, "issues", &"b".repeat(64), 5, &none).is_none());
    // Already approved.
    let file = TrustFile::empty().with_approval(made);
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    assert!(agent_approval(&plain, "issues", &"a".repeat(64), 6, &view).is_none());
    // With the value approved by a user, the agent's create is approved too.
    let user = TrustFile::empty().with_approval(record(
        &"9".repeat(64),
        Origin::User,
        "/work/p",
        "jira.project",
        json!("PROJ"),
    ));
    let view = TrustView {
        file: &user,
        overlay: &overlay,
    };
    let made = agent_approval(&m, "issues", &"a".repeat(64), 7, &view).unwrap();
    assert_eq!(made.settings, m.settings);
}

fn project_param() -> Vec<ResolvedParam> {
    let param = |name: &str, value: Value, from, setting: Option<&str>| ResolvedParam {
        name: name.to_owned(),
        value,
        from,
        setting: setting.map(str::to_owned),
    };
    vec![
        param(
            "jql",
            json!("statusCategory != Done"),
            ParamLevel::Default,
            None,
        ),
        param("limit", json!(100), ParamLevel::Default, None),
        param(
            "project",
            json!("PROJ"),
            ParamLevel::Setting,
            Some("jira.project"),
        ),
    ]
}

/// `manifest()` with the project setting (and the parameter that reads it) set to `project`.
fn with_project(project: &str) -> (ExecutionManifest, Vec<ResolvedParam>) {
    let mut m = manifest();
    m.settings.insert("jira.project".into(), json!(project));
    m.params.insert("project".into(), json!(project));
    let mut params = project_param();
    params[2].value = json!(project);
    (m, params)
}

fn approved_with_project(project: &str, hash: String, at_ms: u64, panel: &str) -> ManifestApproval {
    ManifestApproval {
        hash,
        space: "/work/p".into(),
        panel: panel.into(),
        origin: Origin::User,
        at_ms,
        settings: BTreeMap::from([("jira.project".to_owned(), json!(project))]),
    }
}

fn value_approval(space: &str, key: &str, value: Value) -> ValueApproval {
    ValueApproval {
        space: space.into(),
        key: key.into(),
        value,
        at_ms: 1,
    }
}

#[test]
fn a_value_approval_counts_as_an_approved_value() {
    let overlay = BTreeMap::new();
    let file =
        TrustFile::empty().with_value(value_approval("/work/p", "jira.project", json!("NEW")));
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    assert!(view.value_approved("/work/p", "jira.project", &json!("NEW")));
    assert!(!view.value_approved("/work/p", "jira.project", &json!("OLD")));
    assert!(!view.value_approved("/work/p", "jira.other", &json!("NEW")));
    assert!(!view.value_approved("/work/q", "jira.project", &json!("NEW")));
    let (m, _) = with_project("NEW");
    assert!(view.unapproved_settings(&m).is_empty());
}

#[test]
fn a_changed_value_a_user_approved_follows_the_earlier_approval() {
    let overlay = BTreeMap::new();
    let (earlier, _) = with_project("PROJ");
    let (changed, params) = with_project("NEW");
    let file = TrustFile::empty().with_approval(approved_with_project(
        "PROJ",
        earlier.manifest_hash(),
        5,
        "issues",
    ));

    let none = TrustView {
        file: &file,
        overlay: &overlay,
    };
    assert_eq!(none.approval(&changed.manifest_hash()), None);
    assert_eq!(
        none.value_derived_approval(&changed, "issues", &params),
        None
    );

    let file = file.with_value(value_approval("/work/p", "jira.project", json!("NEW")));
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    assert_eq!(
        view.value_derived_approval(&changed, "issues", &params),
        Some(Origin::User)
    );
    // It is a rule: nothing was recorded and the changed manifest has no approval of its own.
    assert_eq!(view.approval(&changed.manifest_hash()), None);
    // Another panel of the space follows it too.
    assert_eq!(
        view.value_derived_approval(&changed, "other", &params),
        Some(Origin::User)
    );
}

#[test]
fn a_value_no_one_approved_is_never_derived() {
    let overlay = BTreeMap::new();
    let (earlier, _) = with_project("PROJ");
    let (changed, params) = with_project("NEW");
    // Approved: the value "OTHER" and "NEW" for another key and another space, not "NEW" here.
    let file = TrustFile::empty()
        .with_approval(approved_with_project(
            "PROJ",
            earlier.manifest_hash(),
            5,
            "issues",
        ))
        .with_value(value_approval("/work/p", "jira.project", json!("OTHER")))
        .with_value(value_approval("/work/p", "jira.other", json!("NEW")))
        .with_value(value_approval("/work/q", "jira.project", json!("NEW")));
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    assert_eq!(
        view.value_derived_approval(&changed, "issues", &params),
        None
    );
}

#[test]
fn a_changed_plugin_or_parameter_is_never_derived() {
    let overlay = BTreeMap::new();
    let (earlier, _) = with_project("PROJ");
    let file = TrustFile::empty()
        .with_approval(approved_with_project(
            "PROJ",
            earlier.manifest_hash(),
            5,
            "issues",
        ))
        .with_value(value_approval("/work/p", "jira.project", json!("NEW")));
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    let (changed, params) = with_project("NEW");
    assert!(view
        .value_derived_approval(&changed, "issues", &params)
        .is_some());

    let mut plugin = changed.clone();
    plugin.plugin_hash = "b".repeat(64);
    assert_eq!(
        view.value_derived_approval(&plugin, "issues", &params),
        None
    );
    let mut release = changed.clone();
    release.plugin_release.patch = 1;
    assert_eq!(
        view.value_derived_approval(&release, "issues", &params),
        None
    );
    let mut limit = changed.clone();
    limit.params.insert("limit".into(), json!(101));
    assert_eq!(view.value_derived_approval(&limit, "issues", &params), None);
    let mut capability = changed.clone();
    capability.capabilities.push("gh".into());
    assert_eq!(
        view.value_derived_approval(&capability, "issues", &params),
        None
    );
    let mut moved = changed.clone();
    moved.space = "/work/q".into();
    assert_eq!(view.value_derived_approval(&moved, "issues", &params), None);

    // A parameter that doesn't read the setting stays as it is, so the hash differs.
    let mut unbound = params.clone();
    unbound[2].setting = None;
    assert_eq!(
        view.value_derived_approval(&changed, "issues", &unbound),
        None
    );
}

#[test]
fn a_manifest_with_no_changed_value_or_other_keys_is_not_derived() {
    let overlay = BTreeMap::new();
    let (earlier, params) = with_project("PROJ");
    let file = TrustFile::empty()
        .with_approval(approved_with_project(
            "PROJ",
            earlier.manifest_hash(),
            5,
            "issues",
        ))
        .with_value(value_approval("/work/p", "jira.project", json!("PROJ")));
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    // The same values: the approval itself covers it, the rule has no value that differs.
    assert_eq!(
        view.value_derived_approval(&earlier, "issues", &params),
        None
    );
    // No settings at all.
    let mut bare = earlier.clone();
    bare.settings.clear();
    assert_eq!(view.value_derived_approval(&bare, "issues", &params), None);
    // Another set of keys.
    let (mut more, params) = with_project("NEW");
    more.settings.insert("jira.extra".into(), json!(1));
    assert_eq!(view.value_derived_approval(&more, "issues", &params), None);
}

#[test]
fn only_the_newest_candidates_are_tried() {
    let overlay = BTreeMap::new();
    let (earlier, _) = with_project("PROJ");
    let (changed, params) = with_project("NEW");
    let cap = VALUE_DERIVE_CANDIDATES_MAX as u64;
    // The match is the oldest record; newer records of the same keys never match.
    let mut file = TrustFile::empty()
        .with_approval(approved_with_project(
            "PROJ",
            earlier.manifest_hash(),
            1,
            "issues",
        ))
        .with_value(value_approval("/work/p", "jira.project", json!("NEW")));
    for n in 0..cap - 1 {
        file = file.with_approval(approved_with_project(
            &format!("X{n}"),
            format!("{:064x}", n + 1_000),
            100 + n,
            "issues",
        ));
    }
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    assert_eq!(
        view.value_derived_approval(&changed, "issues", &params),
        Some(Origin::User),
        "the 16th candidate is tried"
    );
    let file = file.with_approval(approved_with_project(
        "Y",
        format!("{:064x}", 9_999),
        500,
        "issues",
    ));
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    assert_eq!(
        view.value_derived_approval(&changed, "issues", &params),
        None,
        "the 17th is not"
    );
    // The records of the panel come first: under "issues" the oldest match is tried first,
    // under "other" the sixteen newer records of that panel use up the candidates.
    let mut file = TrustFile::empty()
        .with_approval(approved_with_project(
            "PROJ",
            earlier.manifest_hash(),
            1,
            "issues",
        ))
        .with_value(value_approval("/work/p", "jira.project", json!("NEW")));
    for n in 0..cap {
        file = file.with_approval(approved_with_project(
            &format!("X{n}"),
            format!("{:064x}", n + 2_000),
            100 + n,
            "other",
        ));
    }
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    assert_eq!(
        view.value_derived_approval(&changed, "issues", &params),
        Some(Origin::User)
    );
    assert_eq!(
        view.value_derived_approval(&changed, "other", &params),
        None
    );
}

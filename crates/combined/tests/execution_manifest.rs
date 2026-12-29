//! The execution manifest, its canonical text and hash, and the trust lookups.

use std::collections::BTreeMap;
use std::sync::Arc;

use combined::core::{
    agent_approval, input_hash, parse_kind, resolve, resolve_params, ExecutionManifest, Kind,
    LockInput, ManifestKind, ManifestRead, PanelKinds, ParamLevel, ResolvedParam, SettingsInput,
    TrustView, VALUE_DERIVE_CANDIDATES_MAX,
};
use combined::model::{
    check_loader_files, parse_plugin_manifest, parse_space_settings, plugin_hash, ApprovedPlugin,
    KindId, KindRef, ManifestApproval, Origin, PluginInstall, PluginRef, Release, Scope, TrustFile,
    ValueApproval,
};
use combined::ports::LoadedPlugin;
use serde_json::{json, Value};

type Edit = Box<dyn Fn(&mut ExecutionManifest)>;
type InputEdit = Box<dyn Fn(&mut Inputs)>;
type DefinitionEdit = Box<dyn Fn(&mut Value)>;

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
        mcp_capabilities: Vec::new(),
        paging: Some(("snapshot".into(), "/ref".into())),
        params: BTreeMap::from([
            ("jql".to_owned(), json!("statusCategory != Done")),
            ("limit".to_owned(), json!(100)),
            ("project".to_owned(), json!("PROJ")),
        ]),
        settings: BTreeMap::from([("jira.project".to_owned(), json!("PROJ"))]),
        kind: None,
        page: false,
        reads: Vec::new(),
    }
}

#[test]
fn the_manifest_is_canonical_json_with_a_pinned_hash() {
    let text = format!(
        "{{\"capabilities\":{{\"cli\":[\"jira-search\"],\"mcp\":[]}},\"kind\":null,\"paging\":{{\"key\":\"/ref\",\"mode\":\"snapshot\"}},\"panel_type\":\"issue-list\",\"params\":{{\"jql\":\"statusCategory != Done\",\"limit\":100,\"project\":\"PROJ\"}},\"plugin\":{{\"hash\":\"{}\",\"name\":\"jira\",\"release\":\"1.2.0\",\"scope\":\"host\"}},\"reads\":[],\"settings\":{{\"jira.project\":\"PROJ\"}},\"space\":\"/work/p\",\"version\":2}}",
        "a".repeat(64)
    );
    assert_eq!(manifest().canonical_json(), text);
    // Pinned: a change to the canonical form changes every approval on every host.
    assert_eq!(
        manifest().manifest_hash(),
        "6a6b2bf267f27e0014e6808c3cd364454eb5d63be721fc11b87c0206d61919a5"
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
        format!("{{\"capabilities\":{{\"cli\":[],\"mcp\":[]}},\"kind\":null,\"paging\":null,\"panel_type\":\"issue-list\",\"params\":{{}},\"plugin\":{{\"hash\":\"{}\",\"name\":\"jira\",\"release\":\"1.2.0\",\"scope\":\"host\"}},\"reads\":[],\"settings\":{{}},\"space\":\"/work/p\",\"version\":2}}", "a".repeat(64))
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

/// An update of the plugin changes its release, its hash, what it declares and its kinds.
#[test]
fn a_manifest_only_an_update_changed_names_what_it_adds() {
    let mut base = kind_manifest(&filled_definition(), &followed_definition());
    base.plugin_name = "acme".into();
    let adds = |edit: &dyn Fn(&mut ExecutionManifest)| {
        let mut now = base.clone();
        now.plugin_release.minor += 1;
        now.plugin_hash = "b".repeat(64);
        edit(&mut now);
        now.updated_from(&base)
    };
    let none = adds(&|_| {}).expect("the release and the hash");
    assert_eq!((none.commands.len(), none.tools.len()), (0, 0));
    assert_eq!(none.kind, None);
    let more = adds(&|m| {
        m.capabilities.push("jira-save".into());
        m.mcp_capabilities = vec!["jira/edit".into()];
        let kind = m.kind.as_mut().unwrap();
        kind.contract = "c".repeat(64);
        kind.record = json!("combine/row@1");
        kind.paging = Some(("append".into(), "/x".into()));
    })
    .expect("what the plugin declares");
    assert_eq!(more.commands, ["jira-save"]);
    assert_eq!(more.tools, ["jira/edit"]);
    assert_eq!(more.kind.as_deref(), Some("acme/list"));
    let fewer = adds(&|m| m.capabilities.clear()).expect("less than before");
    assert!(fewer.commands.is_empty());

    let others: Vec<(&str, Edit)> = vec![
        ("space", Box::new(|m| m.space = "/work/q".into())),
        ("plugin", Box::new(|m| m.plugin_name = "jira2".into())),
        (
            "the plugin's major",
            Box::new(|m| m.plugin_release.major = 2),
        ),
        (
            "scope",
            Box::new(|m| m.scope = Scope::Project("/work/p".into())),
        ),
        ("panel type", Box::new(|m| m.panel_type = "other".into())),
        ("paging", Box::new(|m| m.paging = None)),
        (
            "nothing of the plugin",
            Box::new(|m| {
                m.plugin_hash = "a".repeat(64);
                m.kind.as_mut().unwrap().contract = "c".repeat(64);
            }),
        ),
        (
            "a parameter",
            Box::new(|m| {
                m.params.insert("limit".into(), json!(101));
            }),
        ),
        (
            "a setting",
            Box::new(|m| {
                m.settings.insert("jira.project".into(), json!("OTHER"));
            }),
        ),
        ("what it follows", Box::new(|m| m.reads.clear())),
        ("no kind", Box::new(|m| m.kind = None)),
        (
            "another kind",
            Box::new(|m| m.kind.as_mut().unwrap().id = "acme/other".into()),
        ),
        (
            "the kind's major",
            Box::new(|m| m.kind.as_mut().unwrap().major = 2),
        ),
        (
            "the kind's selection",
            Box::new(|m| m.kind.as_mut().unwrap().selection = Some(json!({}))),
        ),
    ];
    for (what, edit) in others {
        assert_eq!(adds(&*edit), None, "{what}");
    }

    // The kind of another plugin, or of another major of this one, is no part of this one's
    // update, unless it stayed the same.
    let mut other_plugin = base.clone();
    other_plugin.plugin_name = "acme-extra".into();
    let mut other_major = base.clone();
    other_major.kind.as_mut().unwrap().major = 2;
    let kinds: [fn(&mut ManifestKind); 3] = [
        |kind| kind.contract = "c".repeat(64),
        |kind| kind.record = json!("combine/row@1"),
        |kind| kind.paging = Some(("append".into(), "/x".into())),
    ];
    for fills_other in [other_plugin, other_major] {
        let mut now = fills_other.clone();
        now.plugin_hash = "b".repeat(64);
        assert!(now.updated_from(&fills_other).is_some());
        for change in kinds {
            let mut now = now.clone();
            change(now.kind.as_mut().unwrap());
            assert_eq!(now.updated_from(&fills_other), None);
        }
    }
}

fn kind(id: &str, major: u32, definition: &Value) -> Kind {
    parse_kind(
        KindId::parse(id).unwrap(),
        major,
        definition.to_string().as_bytes(),
    )
    .unwrap()
}

/// A kind that sets `selected_issue` and reads `selected_pr`.
fn filled_definition() -> Value {
    json!({
        "version": 1, "title": "Acme list", "record": "combine/issue@1",
        "selection": { "sets": "selected_issue", "value": "/ref", "schema": { "type": "object" },
            "reads": "selected_pr" },
        "paging": { "mode": "snapshot", "key": "/ref" },
        "view": {}
    })
}

/// A kind that sets `selected_pr`.
fn followed_definition() -> Value {
    json!({
        "version": 1, "title": "Acme prs", "record": "combine/pull_request@1",
        "selection": { "sets": "selected_pr", "value": "/ref", "schema": { "type": "object" } },
        "paging": { "mode": "snapshot", "key": "/ref" },
        "view": {}
    })
}

fn followed_reference(definition: &Value) -> ManifestRead {
    ManifestRead::reference(
        &KindRef::parse("acme@1/prs").unwrap(),
        &kind("acme/prs", 1, definition),
    )
    .unwrap()
}

/// The manifest of a panel that fills the kind `filled` and follows the kind `followed`.
fn kind_manifest(filled: &Value, followed: &Value) -> ExecutionManifest {
    let filled = kind("acme/list", 1, filled);
    let mut m = manifest();
    m.kind = Some(ManifestKind::of(&filled));
    m.reads = vec![
        ManifestRead::default_of(&filled).unwrap(),
        followed_reference(followed),
    ];
    m
}

#[test]
fn a_selection_edit_changes_the_hash_only_when_the_manifest_holds_it() {
    let base = kind_manifest(&filled_definition(), &followed_definition()).manifest_hash();
    let changes = |edit: &dyn Fn(&mut Value), followed: bool| {
        let (mut filled, mut other) = (filled_definition(), followed_definition());
        edit(if followed { &mut other } else { &mut filled });
        kind_manifest(&filled, &other).manifest_hash() != base
    };
    let edits = |list: Vec<(&'static str, DefinitionEdit)>| list;
    // What the filled kind sets and reads is in the manifest, and so are its record and paging.
    for (what, edit) in edits(vec![
        (
            "sets",
            Box::new(|d| d["selection"]["sets"] = json!("other_key")),
        ),
        (
            "value",
            Box::new(|d| d["selection"]["value"] = json!("/other")),
        ),
        (
            "schema",
            Box::new(|d| d["selection"]["schema"] = json!({ "type": "string" })),
        ),
        (
            "reads",
            Box::new(|d| d["selection"]["reads"] = json!("other_read")),
        ),
        (
            "record",
            Box::new(|d| d["record"] = json!("combine/pull_request@1")),
        ),
        ("paging", Box::new(|d| d["paging"]["key"] = json!("/other"))),
    ]) {
        assert!(changes(&*edit, false), "the filled kind's {what}");
    }
    // What a followed kind sets is in the manifest.
    for (what, edit) in edits(vec![
        (
            "sets",
            Box::new(|d| d["selection"]["sets"] = json!("other_key")),
        ),
        (
            "value",
            Box::new(|d| d["selection"]["value"] = json!("/other")),
        ),
        (
            "schema",
            Box::new(|d| d["selection"]["schema"] = json!({ "type": "string" })),
        ),
    ]) {
        assert!(changes(&*edit, true), "the followed kind's {what}");
    }
    // The rest of a followed kind is not.
    for (what, edit) in edits(vec![
        (
            "record",
            Box::new(|d| d["record"] = json!("combine/issue@1")),
        ),
        (
            "paging",
            Box::new(|d| d["paging"] = json!({ "mode": "append", "key": "/other" })),
        ),
        ("view", Box::new(|d| d["view"] = json!({ "x": 1 }))),
        ("title", Box::new(|d| d["title"] = json!("Other"))),
    ]) {
        assert!(!changes(&*edit, true), "the followed kind's {what}");
    }
    // Nor are the filled kind's view, title and description.
    for (what, edit) in edits(vec![
        ("view", Box::new(|d| d["view"] = json!({ "x": 1 }))),
        ("title", Box::new(|d| d["title"] = json!("Other"))),
        (
            "description",
            Box::new(|d| d["description"] = json!("About it")),
        ),
    ]) {
        assert!(!changes(&*edit, false), "the filled kind's {what}");
    }
    // A kind file's input hash moves with its view, which the manifest hash doesn't.
    let (plain, viewed) = (kind("acme/list", 1, &filled_definition()), {
        let mut definition = filled_definition();
        definition["view"] = json!({ "x": 1 });
        kind("acme/list", 1, &definition)
    });
    assert_eq!(plain.contract_hash(), viewed.contract_hash());
    assert_ne!(
        input_hash(&base, Some(plain.kind_hash())),
        input_hash(&base, Some(viewed.kind_hash()))
    );
    assert_eq!(input_hash(&base, None), base);
}

#[test]
fn reordering_reads_changes_the_hash() {
    let prs = followed_reference(&followed_definition());
    let list = ManifestRead::reference(
        &KindRef::parse("acme@1/list").unwrap(),
        &kind(
            "acme/list",
            1,
            &json!({
                "version": 1, "title": "Acme list", "record": "combine/issue@1",
                "selection": { "sets": "selected_issue", "value": "/ref", "schema": { "type": "object" } },
                "view": {}
            }),
        ),
    )
    .unwrap();
    let mut one = manifest();
    one.reads = vec![list.clone(), prs.clone()];
    let mut other = manifest();
    other.reads = vec![prs, list];
    assert_ne!(one.manifest_hash(), other.manifest_hash());
    assert_ne!(one.canonical_json(), other.canonical_json());
}

#[test]
fn a_kind_manifest_has_the_canonical_text_of_the_worked_examples() {
    let acme_list = kind(
        "acme/list",
        1,
        &json!({
            "version": 1, "title": "Acme list", "record": "combine/issue@1",
            "selection": { "sets": "selected_issue", "value": "/ref", "schema": { "type": "object" } },
            "paging": { "mode": "snapshot", "key": "/ref" }, "view": {}
        }),
    );
    let acme_prs = kind(
        "acme/prs",
        1,
        &json!({
            "version": 1, "title": "Acme prs", "record": "combine/pull_request@1",
            "selection": { "sets": "selected_pr", "value": "/ref", "schema": { "type": "object" } },
            "paging": { "mode": "snapshot", "key": "/ref" }, "view": {}
        }),
    );
    let jira_detail = kind(
        "jira/detail",
        2,
        &json!({
            "version": 1, "title": "Issue detail", "record": "combine/issue@1",
            "selection": { "reads": "selected_issue" }, "view": {}
        }),
    );
    let at = |name: &str, release: (u32, u32, u32), hash: char, panel_type: &str| {
        let mut m = manifest();
        m.plugin_name = name.into();
        m.plugin_release = Release {
            major: release.0,
            minor: release.1,
            patch: release.2,
        };
        m.plugin_hash = hash.to_string().repeat(64);
        m.panel_type = panel_type.into();
        m.capabilities.clear();
        m.paging = None;
        m.params.clear();
        m.settings.clear();
        m
    };

    let mut follows_nothing = at("acme", (1, 0, 0), '1', "issues");
    follows_nothing.capabilities = vec!["acme-issues".into()];
    follows_nothing.paging = Some(("snapshot".into(), "/ref".into()));
    follows_nothing.params = BTreeMap::from([("state".to_owned(), json!("open"))]);
    assert_eq!(
        follows_nothing.canonical_json(),
        format!(
            "{{\"capabilities\":{{\"cli\":[\"acme-issues\"],\"mcp\":[]}},\"kind\":null,\"paging\":{{\"key\":\"/ref\",\"mode\":\"snapshot\"}},\"panel_type\":\"issues\",\"params\":{{\"state\":\"open\"}},\"plugin\":{{\"hash\":\"{}\",\"name\":\"acme\",\"release\":\"1.0.0\",\"scope\":\"host\"}},\"reads\":[],\"settings\":{{}},\"space\":\"/work/p\",\"version\":2}}",
            "1".repeat(64)
        )
    );

    let mut default_read = at("jira", (2, 0, 0), '2', "detail-default");
    default_read.kind = Some(ManifestKind::of(&jira_detail));
    default_read.reads = vec![ManifestRead::default_of(&jira_detail).unwrap()];
    let contract = jira_detail.contract_hash();
    assert_eq!(
        contract,
        sha256_hex(
            br#"{"paging":null,"record":"combine/issue@1","selection":{"reads":"selected_issue"}}"#
        )
    );
    let default_text = format!(
        "{{\"capabilities\":{{\"cli\":[],\"mcp\":[]}},\"kind\":{{\"contract\":\"{contract}\",\"id\":\"jira/detail\",\"major\":2,\"paging\":null,\"record\":\"combine/issue@1\",\"selection\":{{\"reads\":\"selected_issue\"}}}},\"paging\":null,\"panel_type\":\"detail-default\",\"params\":{{}},\"plugin\":{{\"hash\":\"{}\",\"name\":\"jira\",\"release\":\"2.0.0\",\"scope\":\"host\"}},\"reads\":[{{\"key\":\"selected_issue\",\"kind\":null,\"schema\":null,\"value\":null}}],\"settings\":{{}},\"space\":\"/work/p\",\"version\":2}}",
        "2".repeat(64)
    );
    assert_eq!(default_read.canonical_json(), default_text);

    let mut two = default_read.clone();
    two.panel_type = "issue-detail".into();
    two.reads = vec![
        ManifestRead::reference(&KindRef::parse("acme@1/list").unwrap(), &acme_list).unwrap(),
        ManifestRead::reference(&KindRef::parse("acme@1/prs").unwrap(), &acme_prs).unwrap(),
    ];
    assert_eq!(
        two.canonical_json(),
        default_text.replace("detail-default", "issue-detail").replace(
            "[{\"key\":\"selected_issue\",\"kind\":null,\"schema\":null,\"value\":null}]",
            "[{\"key\":\"selected_issue\",\"kind\":\"acme@1/list\",\"schema\":{\"type\":\"object\"},\"value\":\"/ref\"},{\"key\":\"selected_pr\",\"kind\":\"acme@1/prs\",\"schema\":{\"type\":\"object\"},\"value\":\"/ref\"}]"
        )
    );

    let mut fills = at("b", (1, 0, 0), '4', "mine");
    fills.kind = Some(ManifestKind::of(&acme_list));
    let contract = acme_list.contract_hash();
    assert_eq!(
        fills.canonical_json(),
        format!(
            "{{\"capabilities\":{{\"cli\":[],\"mcp\":[]}},\"kind\":{{\"contract\":\"{contract}\",\"id\":\"acme/list\",\"major\":1,\"paging\":{{\"key\":\"/ref\",\"mode\":\"snapshot\"}},\"record\":\"combine/issue@1\",\"selection\":{{\"schema\":{{\"type\":\"object\"}},\"sets\":\"selected_issue\",\"value\":\"/ref\"}}}},\"paging\":null,\"panel_type\":\"mine\",\"params\":{{}},\"plugin\":{{\"hash\":\"{}\",\"name\":\"b\",\"release\":\"1.0.0\",\"scope\":\"host\"}},\"reads\":[],\"settings\":{{}},\"space\":\"/work/p\",\"version\":2}}",
            "4".repeat(64)
        )
    );
    // Pinned: a change to a kind's contract changes every approval of a panel that fills it.
    assert_eq!(
        contract,
        "d89b0ed2312e3d8c895e3a86eceeb3cae39a98f562486d0209288762849c37ac"
    );
    assert_eq!(
        fills.manifest_hash(),
        "6190499c5db9dc8f0614a756cf52bcd0c78201ef584bb06d0e61438799b50b42"
    );
    assert_eq!(
        follows_nothing.manifest_hash(),
        "7b9cd66c09087ae145f9722dd54b32a2ac1ef243820273587ae8b9eb66ad29f9"
    );
    assert_eq!(
        default_read.manifest_hash(),
        "d761968d23c4bd2f9d98308791e8a6b088fbb8717a322e51366e5c027d0d4e3b"
    );
    assert_eq!(
        two.manifest_hash(),
        "c9edfa167e1e9e213865e8b6a8c7fb639304ffa435516931f89d7f79adba3a1c"
    );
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
            page_files: BTreeMap::new(),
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
        ExecutionManifest::from_resolution(
            inputs.space,
            &resolved,
            &resolution,
            &PanelKinds::none(),
        ),
        hash,
    )
}

#[test]
fn the_manifest_built_from_the_real_pipeline_is_canonical_and_pinned() {
    let (manifest, hash) = evaluate(&inputs());
    assert_eq!(hash.len(), 64);
    let expected = format!(
        "{{\"capabilities\":{{\"cli\":[\"jira-search\"],\"mcp\":[]}},\"kind\":null,\"paging\":{{\"key\":\"/ref\",\"mode\":\"snapshot\"}},\"panel_type\":\"issue-list\",\"params\":{{\"jql\":\"statusCategory != Done\",\"limit\":100,\"project\":\"PROJ\"}},\"plugin\":{{\"hash\":\"{hash}\",\"name\":\"jira\",\"release\":\"1.2.0\",\"scope\":\"host\"}},\"reads\":[],\"settings\":{{\"jira.project\":\"PROJ\"}},\"space\":\"/work/p\",\"version\":2}}"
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
    for outside in [
        "title",
        "description",
        "view",
        "placement",
        "panel",
        "id",
        "columns",
        "x_axis",
    ] {
        assert!(!text.contains(&format!("\"{outside}\"")), "{outside}");
    }
}

/// The parameters of a type, one of which a space setting can fill when `bound`.
fn params_of(bound: bool) -> combined::model::ParamSchema {
    let mut team = json!({ "type": "string" });
    if bound {
        team["x-combine-setting"] = json!("jira.team");
    }
    let plugin = json!({ "version": 1, "name": "jira", "release": "1.0.0", "panels": { "issue": {
        "title": "Issue", "produces": "combine/issue@1", "loader": "l.js",
        "params": { "type": "object", "additionalProperties": false,
            "properties": { "limit": { "type": "integer" }, "team": team } } } } });
    let parsed = parse_plugin_manifest(plugin.to_string().as_bytes()).unwrap();
    parsed.panels["issue"].params.clone()
}

#[test]
fn what_an_approval_for_every_space_covers_is_all_but_the_space() {
    let free = params_of(false);
    let base = ExecutionManifest {
        settings: BTreeMap::new(),
        ..manifest()
    };
    let hash = base.every_space_hash(&free).unwrap();
    let text = base
        .canonical_json()
        .replace("\"space\":\"/work/p\"", "\"space\":null");
    assert_ne!(text, base.canonical_json());
    // Pinned: a change to this form changes every such approval on every host.
    assert_eq!(hash, sha256_hex(text.as_bytes()));

    let elsewhere = ExecutionManifest {
        space: "/work/q".into(),
        ..base.clone()
    };
    assert_eq!(elsewhere.every_space_hash(&free).as_ref(), Some(&hash));
    // No space's own manifest has it, whatever its folder is called.
    for space in ["/work/p", "null", ""] {
        let named = ExecutionManifest {
            space: space.into(),
            ..base.clone()
        };
        assert_ne!(named.manifest_hash(), hash);
    }

    let edits: Vec<(&str, Edit)> = vec![
        ("the files", Box::new(|m| m.plugin_hash = "b".repeat(64))),
        ("the release", Box::new(|m| m.plugin_release.patch = 1)),
        ("the plugin", Box::new(|m| m.plugin_name = "jira2".into())),
        ("the type", Box::new(|m| m.panel_type = "other".into())),
        ("a command", Box::new(|m| m.capabilities.push("x".into()))),
        (
            "a tool",
            Box::new(|m| m.mcp_capabilities.push("a/b".into())),
        ),
        ("the paging", Box::new(|m| m.paging = None)),
        (
            "a value",
            Box::new(|m| {
                m.params.insert("limit".into(), json!(1));
            }),
        ),
        (
            "a followed key",
            Box::new(|m| {
                m.reads.push(ManifestRead::Default {
                    key: "selected_issue".into(),
                });
            }),
        ),
        ("a page of its own", Box::new(|m| m.page = true)),
        (
            "the kind",
            Box::new(|m| {
                let definition = filled_definition();
                let filled = kind("jira/list", 1, &definition);
                m.kind = Some(ManifestKind::of(&filled));
            }),
        ),
    ];
    let mut seen = vec![hash];
    for (what, edit) in edits {
        let mut changed = base.clone();
        edit(&mut changed);
        let hash = changed.every_space_hash(&free).unwrap();
        assert!(!seen.contains(&hash), "{what} left the hash as it was");
        seen.push(hash);
    }
}

#[test]
fn a_project_plugin_and_a_type_a_setting_can_fill_have_no_approval_for_every_space() {
    let base = ExecutionManifest {
        settings: BTreeMap::new(),
        ..manifest()
    };
    assert!(base.every_space_hash(&params_of(false)).is_some());
    // The space sets no value: the type could still read one.
    assert_eq!(base.every_space_hash(&params_of(true)), None);
    // A list panel's own file can give a Jira 2 View its site, so spaces can differ in it too.
    let mut given = params_of(false);
    let site = given.properties["limit"].clone();
    given.properties.insert("site".into(), site);
    assert!(base.every_space_hash(&given).is_some());
    let mut jira = base.clone();
    jira.plugin_release.major = 2;
    assert!(jira.every_space_hash(&params_of(false)).is_some());
    assert_eq!(jira.every_space_hash(&given), None);
    let project = ExecutionManifest {
        scope: Scope::Project("/work/p".into()),
        ..base
    };
    assert_eq!(project.every_space_hash(&params_of(false)), None);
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
    other = manifest();
    other.mcp_capabilities.push("jira/Issue.Read".into());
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
    let mut mcp = changed.clone();
    mcp.mcp_capabilities.push("jira/Issue.Read".into());
    assert_eq!(view.value_derived_approval(&mcp, "issues", &params), None);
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

#[test]
fn only_a_page_is_named_in_the_manifest() {
    let without = manifest().canonical_json();
    assert!(!without.contains("page\""), "{without}");
    let page = ExecutionManifest {
        page: true,
        ..manifest()
    };
    assert_eq!(
        page.canonical_json(),
        without.replace(r#""kind":null,"#, r#""kind":null,"page":true,"#)
    );
}

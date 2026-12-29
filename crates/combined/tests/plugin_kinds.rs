//! Plugin kinds in core: how a panel type that fills a kind is checked and described.

use std::collections::BTreeMap;
use std::sync::Arc;

use combined::core::{
    check_plugin, check_plugin_kinds, input_hash, kind_descriptor, list_kinds, resolve,
    resolve_panel_kinds, resolve_params, space_kind, Descriptor, ExecutionManifest, KindIndex,
    KindRegistry, ListedAvailability, ListedKind, LockInput, ManifestRead, PanelKinds, ProblemCode,
    SettingsInput,
};
use combined::model::{
    parse_plugin_manifest, ApprovedPlugin, KindId, KindRef, ParamSchema, PluginInstall, PluginRef,
    Release, Scope,
};
use combined::ports::LoadedPlugin;

const PLUGIN: &str = r#"{"version":1,"name":"acme","release":"1.0.0","kinds":["list"],
"panels":{"mine":{"title":"Mine","kind":"acme@1/list","loader":"l.js"}}}"#;

#[test]
fn a_kind_panel_type_passes_the_install_check_without_a_record_type() {
    let manifest = parse_plugin_manifest(PLUGIN.as_bytes()).unwrap();
    assert_eq!(check_plugin(&manifest), Ok(()));
}

fn plugin(kinds: &str, panels: &str) -> combined::model::PluginManifest {
    let text = format!(
        r#"{{"version":1,"name":"acme","release":"1.2.0","kinds":{kinds},"panels":{panels}}}"#
    );
    parse_plugin_manifest(text.as_bytes()).unwrap()
}

const LIST: &str = r#"{"version":1,"title":"List","record":"combine/issue@1","selection":{"sets":"selected_issue","value":"/ref","schema":{"type":"object"}},"view":{}}"#;
const TWIN: &str = r#"{"version":1,"title":"Twin","record":"combine/issue@1","selection":{"sets":"selected_issue","value":"/id","schema":{"type":"object"}},"view":{}}"#;
const CLASH: &str = r#"{"version":1,"title":"Clash","record":"combine/issue@1","selection":{"sets":"selected_issue","value":"/ref","schema":{"type":"string"}},"view":{}}"#;
const DETAIL: &str = r#"{"version":1,"title":"Detail","record":"combine/issue@1","selection":{"reads":"selected_issue"},"view":{}}"#;
const OWN: &str = r#"{"version":1,"title":"Own","record":{"type":"object"},"view":{}}"#;

fn check(
    manifest: &combined::model::PluginManifest,
    files: &[(&str, &str)],
) -> Result<(), (String, String)> {
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(name, text)| (*name, text.as_bytes()))
        .collect();
    check_plugin_kinds(manifest, &refs)
        .map_err(|error| (error.kind.as_str().to_owned(), error.detail))
}

const MINE: &str = r#"{"mine":{"title":"Mine","kind":"acme@1/list","loader":"l.js"}}"#;

#[test]
fn kind_files_that_pass_the_metamodel_pass_phase_four() {
    let manifest = plugin(r#"["list","detail","own"]"#, MINE);
    let files = [
        ("kinds/list.json", LIST),
        ("kinds/detail.json", DETAIL),
        ("kinds/own.json", OWN),
    ];
    assert_eq!(check(&manifest, &files), Ok(()));
}

#[test]
fn v2_unknown_node_is_structural_input() {
    let manifest = parse_plugin_manifest(PLUGIN.as_bytes()).unwrap();
    let unknown = LIST.replace(r#""view":{}"#, r#""view":{"node":"unknown"}"#);
    assert_eq!(check(&manifest, &[("kinds/list.json", &unknown)]), Ok(()));
    let id = KindId::parse("acme/list").unwrap();
    let mut registry = KindRegistry::with_built_ins().unwrap();
    let registered = registry
        .register_plugin_kind(id.clone(), 1, unknown.as_bytes())
        .unwrap();
    assert!(Arc::ptr_eq(&registered, &registry.resolve(&id).unwrap()));
    assert_eq!(registered.view().unwrap()["node"], "unknown");
}

#[test]
fn a_refused_kind_file_names_its_id_and_the_first_failure_wins() {
    let manifest = plugin(r#"["list","detail"]"#, MINE);
    let files = [("kinds/list.json", "[]"), ("kinds/detail.json", "{")];
    assert_eq!(
        check(&manifest, &files),
        Err((
            "kind".to_owned(),
            "the kind acme/list isn't a JSON object".to_owned()
        ))
    );
}

#[test]
fn two_kinds_that_set_a_key_must_give_it_one_schema() {
    let manifest = plugin(r#"["list","twin","clash"]"#, MINE);
    let same = [("kinds/list.json", LIST), ("kinds/twin.json", TWIN)];
    assert_eq!(check(&manifest, &same), Ok(()));
    let files = [
        ("kinds/list.json", LIST),
        ("kinds/twin.json", TWIN),
        ("kinds/clash.json", CLASH),
    ];
    assert_eq!(
        check(&manifest, &files),
        Err((
            "kind".to_owned(),
            "the kinds acme/list and acme/clash set selected_issue with different selection.schema"
                .to_owned()
        ))
    );
}

#[test]
fn an_own_read_must_name_a_kind_that_sets_a_key() {
    let panels = r#"{"mine":{"title":"Mine","kind":"acme@1/list","loader":"l.js","reads":["acme@1/detail"]}}"#;
    let manifest = plugin(r#"["list","detail"]"#, panels);
    let files = [("kinds/list.json", LIST), ("kinds/detail.json", DETAIL)];
    assert_eq!(
        check(&manifest, &files),
        Err((
            "panel".to_owned(),
            "panels.mine.reads[0] names acme@1/detail, whose kind sets no key".to_owned()
        ))
    );
}

#[test]
fn two_own_reads_may_not_name_one_key() {
    let panels = r#"{"mine":{"title":"Mine","kind":"acme@1/own","loader":"l.js","reads":["jira@1/x","acme@1/list","acme@1/twin"]}}"#;
    let manifest = plugin(r#"["own","list","twin"]"#, panels);
    let files = [
        ("kinds/own.json", OWN),
        ("kinds/list.json", LIST),
        ("kinds/twin.json", TWIN),
    ];
    assert_eq!(
        check(&manifest, &files),
        Err((
            "panel".to_owned(),
            "panels.mine.reads[2] names acme@1/twin, which sets selected_issue as reads[1] does"
                .to_owned()
        ))
    );
}

#[test]
fn reads_of_other_plugins_and_other_majors_are_left_to_evaluation() {
    let panels = r#"{"mine":{"title":"Mine","kind":"acme@1/list","loader":"l.js","reads":["jira@1/a","jira@1/b","acme@2/detail"]}}"#;
    let manifest = plugin(r#"["list"]"#, panels);
    assert_eq!(check(&manifest, &[("kinds/list.json", LIST)]), Ok(()));
}

const SPACE: &str = "/work/p";

/// A kind file that sets the key `key` with `schema`.
fn setter(key: &str, schema: &str) -> String {
    format!(
        r#"{{"version":1,"title":"Sets {key}","record":"combine/issue@1","selection":{{"sets":"{key}","value":"/ref","schema":{schema}}},"paging":{{"mode":"snapshot","key":"/ref"}},"view":{{}}}}"#
    )
}

fn installed(
    scope: Scope,
    release: &str,
    hash: char,
    manifest: &str,
    kinds: &[(&str, &str)],
) -> LoadedPlugin {
    let manifest = parse_plugin_manifest(manifest.as_bytes()).unwrap();
    let hash = hash.to_string().repeat(64);
    LoadedPlugin {
        install: PluginInstall {
            scope,
            name: manifest.name.clone(),
            release: Release::parse(release).unwrap(),
            hash: hash.clone(),
            at_ms: 1,
        },
        approved: Ok(Arc::new(ApprovedPlugin {
            manifest,
            hash,
            loaders: BTreeMap::from([("l.js".to_owned(), Arc::from("export default 1;"))]),
            page_files: BTreeMap::new(),
            kinds: kinds
                .iter()
                .map(|(name, text)| ((*name).to_owned(), Arc::from(text.as_bytes())))
                .collect(),
        })),
    }
}

/// `acme` 1.0.0 with the kinds `list` (sets `selected_issue`) and `prs` (sets `selected_pr`).
fn acme(hash: char, list: &str) -> LoadedPlugin {
    let prs = setter("selected_pr", r#"{"type":"object"}"#);
    installed(
        Scope::Host,
        "1.0.0",
        hash,
        r#"{"version":1,"name":"acme","release":"1.0.0","kinds":["list","prs","detail"],
"panels":{"issues":{"title":"Issues","produces":"combine/issue@1","loader":"l.js"}}}"#,
        &[
            ("list", list),
            ("prs", &prs),
            ("detail", &DETAIL.replace("selected_issue", "selected_pr")),
        ],
    )
}

fn jira(panel: &str, kinds: &[(&str, &str)]) -> LoadedPlugin {
    let names: Vec<String> = kinds
        .iter()
        .map(|(name, _)| format!("\"{name}\""))
        .collect();
    let manifest = format!(
        r#"{{"version":1,"name":"jira","release":"2.0.0","kinds":[{}],"panels":{{"p":{panel}}}}}"#,
        names.join(",")
    );
    installed(Scope::Host, "2.0.0", 'b', &manifest, kinds)
}

/// The kinds `jira`'s panel type `p` resolves to, or the `kind_missing` message.
fn resolved_kinds(plugins: &[LoadedPlugin], index: &KindIndex) -> Result<PanelKinds, String> {
    let resolved = resolve(
        &PluginRef::parse("jira@2/p").unwrap(),
        SPACE,
        plugins,
        &LockInput::Missing,
    )
    .unwrap();
    resolve_panel_kinds(&resolved, SPACE, plugins, &LockInput::Missing, index).map_err(|problem| {
        assert_eq!(problem.code, ProblemCode::KindMissing);
        problem.message
    })
}

fn indexed(plugins: &[LoadedPlugin]) -> KindIndex {
    let mut index = KindIndex::new();
    index.refresh(plugins);
    index
}

fn missing(panel: &str, kinds: &[(&str, &str)], others: Vec<LoadedPlugin>) -> String {
    let mut plugins = vec![jira(panel, kinds)];
    plugins.extend(others);
    let index = indexed(&plugins);
    resolved_kinds(&plugins, &index).unwrap_err()
}

const FILLS_ACME: &str = r#"{"title":"P","kind":"acme@1/list","loader":"l.js"}"#;

#[test]
fn the_index_holds_the_built_in_kinds_and_each_loaded_plugins_kinds() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let plugin = acme('a', &list);
    let index = indexed(std::slice::from_ref(&plugin));
    assert!(index.built_in(1, "issue-list").is_some());
    assert!(index.built_in(2, "issue-list").is_none());
    assert!(index.built_in(1, "nothing").is_none());
    let kind = index.plugin_kind(&"a".repeat(64), "list").unwrap();
    assert_eq!(kind.id().to_string(), "acme/list");
    assert_eq!(kind.major(), 1);
    assert!(index.plugin_kind(&"a".repeat(64), "other").is_none());
    assert!(index.plugin_kind(&"c".repeat(64), "list").is_none());
}

#[test]
fn a_refresh_keeps_a_hash_still_loaded_and_forgets_the_rest() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let (first, second) = (acme('a', &list), acme('c', &list));
    let mut index = KindIndex::new();
    index.refresh(&[first.clone(), second]);
    let kept = index.plugin_kind(&"a".repeat(64), "list").unwrap();
    index.refresh(std::slice::from_ref(&first));
    assert!(Arc::ptr_eq(
        &kept,
        &index.plugin_kind(&"a".repeat(64), "list").unwrap()
    ));
    assert!(index.plugin_kind(&"c".repeat(64), "list").is_none());
    index.refresh(&[]);
    assert!(index.plugin_kind(&"a".repeat(64), "list").is_none());
}

#[test]
fn a_kind_file_that_fails_to_parse_and_an_unusable_install_are_absent() {
    let mut broken = acme('a', "{");
    let index = indexed(std::slice::from_ref(&broken));
    assert!(index.plugin_kind(&"a".repeat(64), "list").is_none());
    assert!(index.plugin_kind(&"a".repeat(64), "prs").is_some());
    broken.approved = Err("its files changed".to_owned());
    let index = indexed(&[broken]);
    assert!(index.plugin_kind(&"a".repeat(64), "prs").is_none());
}

#[test]
fn a_panel_type_that_fills_no_kind_resolves_to_none() {
    let plugins = [jira(
        r#"{"title":"P","produces":"combine/issue@1","loader":"l.js"}"#,
        &[],
    )];
    let kinds = resolved_kinds(&plugins, &indexed(&plugins)).unwrap();
    assert!(kinds.filled.is_none() && kinds.reads.is_empty());
}

#[test]
fn a_panel_type_fills_its_own_kind_and_reads_the_kinds_default_key() {
    let plugins = [jira(
        r#"{"title":"P","kind":"jira@2/detail","loader":"l.js"}"#,
        &[("detail", DETAIL)],
    )];
    let kinds = resolved_kinds(&plugins, &indexed(&plugins)).unwrap();
    assert_eq!(kinds.filled.unwrap().id().to_string(), "jira/detail");
    assert_eq!(
        kinds.reads,
        [ManifestRead::Default {
            key: "selected_issue".to_owned()
        }]
    );
}

#[test]
fn a_kind_with_no_default_read_reads_nothing_and_so_does_on_event() {
    let plain = [jira(
        r#"{"title":"P","kind":"jira@2/list","loader":"l.js"}"#,
        &[("list", LIST)],
    )];
    assert!(resolved_kinds(&plain, &indexed(&plain))
        .unwrap()
        .reads
        .is_empty());
    let events = [jira(
        r#"{"title":"P","kind":"jira@2/detail","loader":"l.js","refresh":{"on_event":[{"topic":"terminal.*"}]}}"#,
        &[("detail", DETAIL)],
    )];
    let kinds = resolved_kinds(&events, &indexed(&events)).unwrap();
    assert!(kinds.filled.is_some() && kinds.reads.is_empty());
}

#[test]
fn a_panel_type_fills_a_built_in_kind_and_another_plugins_kind() {
    let built_in = [jira(
        r#"{"title":"P","kind":"combine@1/issue-list","loader":"l.js"}"#,
        &[],
    )];
    let kinds = resolved_kinds(&built_in, &indexed(&built_in)).unwrap();
    assert_eq!(kinds.filled.unwrap().id().to_string(), "combine/issue-list");
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let mut plugins = vec![jira(FILLS_ACME, &[]), acme('a', &list)];
    let kinds = resolved_kinds(&plugins, &indexed(&plugins)).unwrap();
    assert_eq!(kinds.filled.unwrap().id().to_string(), "acme/list");
    // The project's install serves the space when its major matches.
    plugins.push(installed(
        Scope::Project(SPACE.into()),
        "1.1.0",
        'd',
        r#"{"version":1,"name":"acme","release":"1.1.0","kinds":["list"],
"panels":{"issues":{"title":"Issues","produces":"combine/issue@1","loader":"l.js"}}}"#,
        &[("list", &setter("selected_issue", r#"{"type":"string"}"#))],
    ));
    let filled = resolved_kinds(&plugins, &indexed(&plugins))
        .unwrap()
        .filled
        .unwrap();
    assert_eq!(filled.id().to_string(), "acme/list");
    assert_eq!(filled.definition()["selection"]["schema"]["type"], "string");
}

#[test]
fn reads_resolve_in_order_across_plugins() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let panel = r#"{"title":"P","kind":"jira@2/detail","loader":"l.js","reads":["acme@1/list","acme@1/prs"]}"#;
    let plugins = [jira(panel, &[("detail", DETAIL)]), acme('a', &list)];
    let kinds = resolved_kinds(&plugins, &indexed(&plugins)).unwrap();
    let keys: Vec<&str> = kinds
        .reads
        .iter()
        .map(|read| match read {
            ManifestRead::Reference { key, .. } => key.as_str(),
            ManifestRead::Default { .. } => "default",
        })
        .collect();
    assert_eq!(keys, ["selected_issue", "selected_pr"]);
}

#[test]
fn r1_the_plugin_isnt_installed() {
    assert_eq!(
        missing(FILLS_ACME, &[], vec![]),
        "This panel fills acme@1/list, which isn't installed on this host: the plugin acme isn't installed"
    );
}

#[test]
fn r2_the_plugin_is_installed_at_other_majors() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let project = installed(
        Scope::Project(SPACE.into()),
        "3.0.1",
        'e',
        r#"{"version":1,"name":"acme","release":"3.0.1","panels":{"i":{"title":"I","produces":"combine/issue@1","loader":"l.js"}}}"#,
        &[],
    );
    let mut host = acme('a', &list);
    host.install.release = Release::parse("2.0.0").unwrap();
    assert_eq!(
        missing(FILLS_ACME, &[], vec![host, project]),
        "This panel fills acme@1/list, which isn't installed on this host: this host has acme 2.0.0 for this host and 3.0.1 for this project"
    );
}

#[test]
fn r3_and_r4_the_chosen_install_cant_be_used() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let mut broken = acme('a', &list);
    broken.approved = Err("its files changed".to_owned());
    assert_eq!(
        missing(FILLS_ACME, &[], vec![broken]),
        "This panel fills acme@1/list, which isn't installed on this host: acme 1.0.0 (for this host) can't be used: its files changed"
    );
    let lock = combined::model::parse_plugin_lock(
        serde_json::json!({"version": 1, "plugins": {"acme": {"release": "1.0.0", "hash": "f".repeat(64)}}})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let plugins = [jira(FILLS_ACME, &[]), acme('a', &list)];
    let index = indexed(&plugins);
    let resolved = resolve(
        &PluginRef::parse("jira@2/p").unwrap(),
        SPACE,
        &plugins,
        &LockInput::Loaded(&lock),
    )
    .unwrap();
    let problem = resolve_panel_kinds(
        &resolved,
        SPACE,
        &plugins,
        &LockInput::Loaded(&lock),
        &index,
    )
    .unwrap_err();
    assert_eq!(problem.code, ProblemCode::KindMissing);
    assert!(
        problem.message.starts_with(
            "This panel fills acme@1/list, which isn't installed on this host: the project's plugins.lock.json pins acme 1.0.0"
        ),
        "{}",
        problem.message
    );
}

#[test]
fn r5_the_install_has_no_such_kind() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let panel = r#"{"title":"P","kind":"acme@1/nothing","loader":"l.js"}"#;
    assert_eq!(
        missing(panel, &[], vec![acme('a', &list)]),
        "This panel fills acme@1/nothing, which isn't installed on this host: acme 1.0.0 (for this host) has no kind nothing"
    );
    // An own kind whose file failed to parse is absent from the index.
    let own = r#"{"title":"P","kind":"jira@2/broken","loader":"l.js"}"#;
    assert_eq!(
        missing(own, &[("broken", "{")], vec![]),
        "This panel fills jira@2/broken, which isn't installed on this host: jira 2.0.0 (for this host) has no kind broken"
    );
}

#[test]
fn r6_and_r7_the_built_in_kinds() {
    let panel = r#"{"title":"P","kind":"combine@1/nothing","loader":"l.js"}"#;
    assert_eq!(
        missing(panel, &[], vec![]),
        "This panel fills combine@1/nothing, which isn't installed on this host: Combine has no built-in kind combine/nothing"
    );
    let panel = r#"{"title":"P","kind":"combine@2/issue-list","loader":"l.js"}"#;
    assert_eq!(
        missing(panel, &[], vec![]),
        "This panel fills combine@2/issue-list, which isn't installed on this host: Combine's built-in kinds are at major 1"
    );
}

#[test]
fn a_self_reference_at_another_major_resolves_like_another_plugins_kind() {
    let panel = r#"{"title":"P","kind":"jira@1/detail","loader":"l.js"}"#;
    assert_eq!(
        missing(panel, &[("detail", DETAIL)], vec![]),
        "This panel fills jira@1/detail, which isn't installed on this host: this host has jira 2.0.0 for this host"
    );
}

#[test]
fn a_followed_kind_that_is_missing_says_follows() {
    let panel = r#"{"title":"P","kind":"jira@2/detail","loader":"l.js","reads":["acme@1/list"]}"#;
    assert_eq!(
        missing(panel, &[("detail", DETAIL)], vec![]),
        "This panel follows acme@1/list, which isn't installed on this host: the plugin acme isn't installed"
    );
}

#[test]
fn a_followed_kind_that_sets_no_key_is_refused() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let panel = r#"{"title":"P","kind":"jira@2/detail","loader":"l.js","reads":["acme@1/detail"]}"#;
    assert_eq!(
        missing(panel, &[("detail", DETAIL)], vec![acme('a', &list)]),
        "This panel follows acme@1/detail, whose kind sets no key"
    );
}

#[test]
fn two_followed_kinds_may_not_set_one_key() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let other = installed(
        Scope::Host,
        "1.0.0",
        'c',
        r#"{"version":1,"name":"zed","release":"1.0.0","kinds":["tickets"],"panels":{"i":{"title":"I","produces":"combine/issue@1","loader":"l.js"}}}"#,
        &[("tickets", &setter("selected_issue", r#"{"type":"object"}"#))],
    );
    let panel = r#"{"title":"P","kind":"jira@2/detail","loader":"l.js","reads":["acme@1/list","zed@1/tickets"]}"#;
    assert_eq!(
        missing(panel, &[("detail", DETAIL)], vec![acme('a', &list), other]),
        "This panel follows zed@1/tickets, which sets selected_issue as acme@1/list does"
    );
}

#[test]
fn the_filled_kind_is_resolved_before_the_reads() {
    let panel = r#"{"title":"P","kind":"zed@1/a","loader":"l.js","reads":["acme@1/list"]}"#;
    assert_eq!(
        missing(panel, &[], vec![]),
        "This panel fills zed@1/a, which isn't installed on this host: the plugin zed isn't installed"
    );
}

/// The manifest hash and input hash of `b`'s panel that fills `acme@1/list`, where `list` is the
/// kind file `acme` ships.
fn hashes_of_filling(list: &str) -> (String, String) {
    let plugins = [jira(FILLS_ACME, &[]), acme('a', list)];
    let index = indexed(&plugins);
    let resolved = resolve(
        &PluginRef::parse("jira@2/p").unwrap(),
        SPACE,
        &plugins,
        &LockInput::Missing,
    )
    .unwrap();
    let kinds =
        resolve_panel_kinds(&resolved, SPACE, &plugins, &LockInput::Missing, &index).unwrap();
    let resolution = resolve_params(
        &ParamSchema::default(),
        &BTreeMap::new(),
        SettingsInput::Missing,
    )
    .unwrap();
    let manifest =
        ExecutionManifest::from_resolution(SPACE, &resolved, &resolution, &kinds).manifest_hash();
    let input = input_hash(
        &manifest,
        kinds.filled.as_deref().map(|kind| kind.kind_hash()),
    );
    (manifest, input)
}

#[test]
fn a_filled_kinds_selection_or_paging_change_changes_the_filling_panels_manifest() {
    let base = setter("selected_issue", r#"{"type":"object"}"#);
    let (manifest, _) = hashes_of_filling(&base);
    for (what, edited) in [
        ("sets", base.replace("selected_issue", "other")),
        (
            "value",
            base.replace(r#""value":"/ref""#, r#""value":"/id""#),
        ),
        (
            "schema",
            base.replace(r#"{"type":"object"}"#, r#"{"type":"string"}"#),
        ),
        (
            "paging",
            base.replace(r#""key":"/ref"}"#, r#""key":"/id"}"#),
        ),
        ("record", base.replace("issue@1", "pull_request@1")),
    ] {
        assert_ne!(hashes_of_filling(&edited).0, manifest, "{what}");
    }
}

#[test]
fn a_filled_kinds_view_change_moves_the_input_hash_and_not_the_manifest() {
    let base = setter("selected_issue", r#"{"type":"object"}"#);
    let (manifest, input) = hashes_of_filling(&base);
    for (what, edited) in [
        ("view", base.replace(r#""view":{}"#, r#""view":{"x":1}"#)),
        ("title", base.replace("Sets selected_issue", "Renamed")),
    ] {
        let (changed_manifest, changed_input) = hashes_of_filling(&edited);
        assert_eq!(changed_manifest, manifest, "{what}");
        assert_ne!(changed_input, input, "{what}");
    }
}

#[test]
fn input_hash_is_the_manifest_hash_without_a_kind() {
    assert_eq!(input_hash("abc", None), "abc");
    let with = input_hash("abc", Some("def"));
    assert_ne!(with, "abc");
    assert_eq!(with, combined::core::sha256_hex("abc\ndef"));
}

#[test]
fn a_registry_kind_gets_a_descriptor_with_its_record_type_and_paging() {
    let plugins = [
        jira(FILLS_ACME, &[]),
        acme('a', &setter("selected_issue", r#"{"type":"object"}"#)),
    ];
    let index = indexed(&plugins);
    let kind = index.plugin_kind(&"a".repeat(64), "list").unwrap();
    let combined::core::RunDescriptor::Registry(descriptor) = kind_descriptor("jira", &kind) else {
        panic!("expected a registry descriptor");
    };
    let paging = kind.paging().cloned();
    assert!(paging.is_some());
    assert_eq!(
        descriptor,
        Descriptor::of_kind(combined::core::RecordType::Issue, paging, Some("jira"))
    );
    assert!(descriptor.columns.is_empty() && descriptor.x_axis.is_none());
}

#[test]
fn an_own_record_schema_kind_gets_its_own_descriptor() {
    let mut plugin = acme('a', &setter("selected_issue", r#"{"type":"object"}"#));
    if let Ok(approved) = &mut plugin.approved {
        Arc::make_mut(approved)
            .kinds
            .insert("own".to_owned(), Arc::from(OWN.as_bytes()));
    }
    let index = indexed(&[plugin]);
    let kind = index.plugin_kind(&"a".repeat(64), "own").unwrap();
    let descriptor = kind_descriptor("jira", &kind);
    assert_eq!(descriptor.name(), "acme/own@1");
    assert!(descriptor.is_table());
    assert!(matches!(descriptor, combined::core::RunDescriptor::Own(_)));
}

fn references(listed: &[ListedKind]) -> Vec<String> {
    listed
        .iter()
        .map(|entry| entry.reference.to_string())
        .collect()
}

fn reference(text: &str) -> KindRef {
    KindRef::parse(text).unwrap()
}

fn pin_to_another_release() -> combined::model::PluginLock {
    combined::model::parse_plugin_lock(
        serde_json::json!({"version": 1, "plugins": {"acme": {"release": "1.0.0", "hash": "f".repeat(64)}}})
            .to_string()
            .as_bytes(),
    )
    .unwrap()
}

/// `acme` 1.1.0 installed in `SPACE` alone, with the one kind `list`.
fn project_acme(hash: char, major_one: bool) -> LoadedPlugin {
    let (release, manifest_release) = if major_one {
        ("1.1.0", "1.1.0")
    } else {
        ("2.0.0", "2.0.0")
    };
    installed(
        Scope::Project(SPACE.to_owned()),
        release,
        hash,
        &format!(
            r#"{{"version":1,"name":"acme","release":"{manifest_release}","kinds":["list"],
"panels":{{"issues":{{"title":"Issues","produces":"combine/issue@1","loader":"l.js"}}}}}}"#
        ),
        &[("list", &TWIN.replace("Twin", "Project list"))],
    )
}

#[test]
fn the_index_lists_the_built_ins_and_each_plugins_kinds_in_name_order() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let index = indexed(&[acme('a', &list)]);
    let built_ins = index.built_ins();
    assert_eq!(built_ins.len(), 7);
    assert!(built_ins
        .iter()
        .all(|kind| kind.id().plugin() == "combine" && kind.major() == 1));
    let names: Vec<String> = index
        .plugin_kinds(&"a".repeat(64))
        .map(|kind| kind.id().kind().to_owned())
        .collect();
    assert_eq!(names, ["detail", "list", "prs"]);
    assert_eq!(index.plugin_kinds(&"c".repeat(64)).count(), 0);
}

#[test]
fn list_kinds_lists_the_built_ins_first_then_plugin_kinds_by_reference() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let plugins = [acme('a', &list), jira(FILLS_ACME, &[("seed", LIST)])];
    let index = indexed(&plugins);
    let listed = list_kinds(SPACE, &plugins, &LockInput::Missing, &index);
    let names = references(&listed);
    assert_eq!(listed.len(), 11);
    let (built_ins, plugin_kinds) = names.split_at(7);
    assert!(built_ins.iter().all(|name| name.starts_with("combine@1/")));
    let mut sorted = built_ins.to_vec();
    sorted.sort();
    assert_eq!(built_ins, sorted);
    assert_eq!(
        plugin_kinds,
        ["acme@1/detail", "acme@1/list", "acme@1/prs", "jira@2/seed"]
    );
    assert!(listed[..7].iter().all(|entry| entry.availability.is_none()));
    assert!(listed[7..]
        .iter()
        .all(|entry| entry.availability == Some(ListedAvailability::Available)));
    assert_eq!(listed[8].kind.id().to_string(), "acme/list");
}

#[test]
fn a_project_install_hides_the_host_install_at_the_same_major() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let (host, project) = (acme('a', &list), project_acme('d', true));
    let plugins = [host, project];
    let index = indexed(&plugins);
    let here = list_kinds(SPACE, &plugins, &LockInput::Missing, &index);
    assert_eq!(&references(&here)[7..], ["acme@1/list"]);
    assert_eq!(here[7].kind.title(), "Project list");
    let chosen = space_kind(
        &reference("acme@1/list"),
        SPACE,
        &plugins,
        &LockInput::Missing,
        &index,
    )
    .unwrap();
    assert!(Arc::ptr_eq(&chosen, &here[7].kind));
    let elsewhere = list_kinds("/work/other", &plugins, &LockInput::Missing, &index);
    assert_eq!(
        &references(&elsewhere)[7..],
        ["acme@1/detail", "acme@1/list", "acme@1/prs"]
    );
    assert_eq!(elsewhere[8].kind.title(), "Sets selected_issue");

    let other_major = [acme('a', &list), project_acme('e', false)];
    let index = indexed(&other_major);
    let both = list_kinds(SPACE, &other_major, &LockInput::Missing, &index);
    assert_eq!(
        &references(&both)[7..],
        ["acme@1/detail", "acme@1/list", "acme@1/prs", "acme@2/list"]
    );
}

#[test]
fn a_lockfile_mismatch_lists_its_kinds_and_space_kind_refuses_them() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let plugins = [acme('a', &list)];
    let index = indexed(&plugins);
    let lock = pin_to_another_release();
    let lock = LockInput::Loaded(&lock);
    let listed = list_kinds(SPACE, &plugins, &lock, &index);
    assert_eq!(listed.len(), 10);
    assert!(listed[7..]
        .iter()
        .all(|entry| entry.availability == Some(ListedAvailability::LockfileMismatch)));
    let refusal =
        space_kind(&reference("acme@1/list"), SPACE, &plugins, &lock, &index).unwrap_err();
    assert!(refusal.contains("acme"), "{refusal}");
    assert!(!refusal.contains("has no kind"), "{refusal}");
    assert!(space_kind(
        &reference("combine@1/issue-list"),
        SPACE,
        &plugins,
        &lock,
        &index
    )
    .is_ok());
}

#[test]
fn an_unusable_lockfile_lists_plugin_kinds_and_space_kind_refuses_all_but_built_ins() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let plugins = [acme('a', &list)];
    let index = indexed(&plugins);
    let lock = LockInput::Unusable("it isn't JSON");
    let listed = list_kinds(SPACE, &plugins, &lock, &index);
    assert_eq!(listed.len(), 10);
    assert!(listed[7..]
        .iter()
        .all(|entry| entry.availability == Some(ListedAvailability::LockfileUnusable)));
    assert_eq!(
        space_kind(&reference("acme@1/list"), SPACE, &plugins, &lock, &index).unwrap_err(),
        "the plugin lockfile can't be used: it isn't JSON"
    );
    assert_eq!(
        space_kind(&reference("nope@1/x"), SPACE, &plugins, &lock, &index).unwrap_err(),
        "the plugin lockfile can't be used: it isn't JSON"
    );
    assert!(space_kind(
        &reference("combine@1/issue-list"),
        SPACE,
        &plugins,
        &lock,
        &index
    )
    .is_ok());
}

#[test]
fn an_unusable_install_lists_no_kinds_and_space_kind_gives_its_reason() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let mut broken = acme('a', &list);
    broken.approved = Err("its files changed".to_owned());
    let plugins = [broken];
    let index = indexed(&plugins);
    let listed = list_kinds(SPACE, &plugins, &LockInput::Missing, &index);
    assert_eq!(listed.len(), 7);
    assert!(listed.iter().all(|entry| entry.availability.is_none()));
    assert_eq!(
        space_kind(
            &reference("acme@1/list"),
            SPACE,
            &plugins,
            &LockInput::Missing,
            &index
        )
        .unwrap_err(),
        "acme 1.0.0 (for this host) can't be used: its files changed"
    );
}

#[test]
fn space_kind_gives_the_resolvers_reasons() {
    let list = setter("selected_issue", r#"{"type":"object"}"#);
    let plugins = [acme('a', &list), jira(FILLS_ACME, &[("seed", "{")])];
    let index = indexed(&plugins);
    let reason = |text: &str| {
        space_kind(
            &reference(text),
            SPACE,
            &plugins,
            &LockInput::Missing,
            &index,
        )
        .unwrap_err()
    };
    assert_eq!(reason("nope@1/x"), "the plugin nope isn't installed");
    assert_eq!(
        reason("acme@2/list"),
        "this host has acme 1.0.0 for this host"
    );
    assert_eq!(
        reason("combine@2/issue-list"),
        "Combine's built-in kinds are at major 1"
    );
    assert_eq!(
        reason("combine@1/nothing"),
        "Combine has no built-in kind combine/nothing"
    );
    assert_eq!(
        reason("acme@1/missing"),
        "acme 1.0.0 (for this host) has no kind missing"
    );
    assert_eq!(
        reason("jira@2/seed"),
        "jira 2.0.0 (for this host) has no kind seed"
    );
    let listed = list_kinds(SPACE, &plugins, &LockInput::Missing, &index);
    assert!(!references(&listed).contains(&"jira@2/seed".to_owned()));
}

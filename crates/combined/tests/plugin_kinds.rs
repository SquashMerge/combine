//! Plugin kinds in core: how a panel type that fills a kind is checked and described.

use combined::core::{check_plugin, check_plugin_kinds, panel_descriptor};
use combined::model::parse_plugin_manifest;

const PLUGIN: &str = r#"{"version":1,"name":"acme","release":"1.0.0","kinds":["list"],
"panels":{"mine":{"title":"Mine","kind":"acme@1/list","loader":"l.js"}}}"#;

#[test]
fn a_kind_panel_type_passes_the_install_check_without_a_record_type() {
    let manifest = parse_plugin_manifest(PLUGIN.as_bytes()).unwrap();
    assert_eq!(check_plugin(&manifest), Ok(()));
}

#[test]
fn a_kind_panel_types_descriptor_says_this_daemon_does_not_run_kind_panels_yet() {
    let manifest = parse_plugin_manifest(PLUGIN.as_bytes()).unwrap();
    let error = panel_descriptor("acme", "mine", &manifest.panels["mine"]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "panel: panels.mine fills a kind; this daemon doesn't run kind panels yet"
    );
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

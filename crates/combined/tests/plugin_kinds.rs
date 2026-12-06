//! Plugin kinds in core: how a panel type that fills a kind is checked and described.

use combined::core::{check_plugin, panel_descriptor};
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

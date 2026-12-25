#![cfg(feature = "test-support")]
//! The built-in panels as the app's picker lists them are the daemon's listings of them.

fn is_the_apps(fixture: &str, listing: combine_protocol::PanelTypeListing) {
    let path = format!(
        "{}/../../app/web/test/fixtures/{fixture}",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(path).unwrap();
    let fixture: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_value(listing).unwrap(), fixture);
}

#[test]
fn the_apps_built_in_events_type_is_the_daemons() {
    is_the_apps(
        "events-panel-type.json",
        combined::core::events_type_listing(),
    );
}

#[test]
fn the_apps_built_in_changes_type_is_the_daemons() {
    is_the_apps(
        "changes-panel-type.json",
        combined::core::changes_type_listing(),
    );
}

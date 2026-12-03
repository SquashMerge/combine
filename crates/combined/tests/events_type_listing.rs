#![cfg(feature = "test-support")]
//! The Events panel as the app's picker lists it is the daemon's listing of it.

#[test]
fn the_apps_built_in_events_type_is_the_daemons() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../app/web/test/fixtures/events-panel-type.json"
    );
    let text = std::fs::read_to_string(path).unwrap();
    let fixture: serde_json::Value = serde_json::from_str(&text).unwrap();
    let listing = serde_json::to_value(combined::core::events_type_listing()).unwrap();
    assert_eq!(listing, fixture);
}

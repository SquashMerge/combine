#![cfg(feature = "test-support")]
//! The built-in panels as the app's picker lists them are the daemon's listings of them, and the
//! topics its Events form knows are the daemon's.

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

/// The app's form checks a topic itself: `app/web/test/model/eventTopics.test.ts` reads the same file.
#[test]
fn the_apps_event_topics_and_grammar_are_the_daemons() {
    let path = format!(
        "{}/../../app/web/test/fixtures/events-topics.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let fixture: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let texts =
        |key: &str| -> Vec<String> { serde_json::from_value(fixture[key].clone()).unwrap() };

    let built_in: Vec<&str> = combined::core::BUILT_IN_TOPICS
        .iter()
        .map(|built_in| built_in.topic)
        .collect();
    assert_eq!(texts("built_in"), built_in);
    assert_eq!(fixture["patterns_max"], combined::core::PATTERNS_MAX);
    assert_eq!(
        fixture["pattern_max_bytes"],
        combined::core::PATTERN_MAX_BYTES
    );
    for pattern in texts("accepted") {
        assert!(
            combined::core::parse_topics_param(&pattern).is_ok(),
            "{pattern:?} is accepted"
        );
    }
    for pattern in texts("refused") {
        assert!(
            combined::core::parse_topics_param(&pattern).is_err(),
            "{pattern:?} is refused"
        );
    }
}

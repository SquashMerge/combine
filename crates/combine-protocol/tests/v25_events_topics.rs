//! Protocol 25: the topics an Events panel shows, on its `panels` entry, and where a selection was
//! chosen, which its line takes the title from (#524).

mod common;

use combine_protocol::*;
use common::decode_client;

#[test]
fn a_plugin_entry_has_topics_only_when_it_has_them() {
    let plain = r#"{"reference":"combine@1/events","kind":null,"refresh":null,"manifest_hash":null,"announcement":null}"#;
    let mut plugin: PluginPanel = serde_json::from_str(plain).unwrap();
    assert_eq!(plugin.topics, None);
    assert_eq!(serde_json::to_string(&plugin).unwrap(), plain);
    plugin.topics = Some(Box::new("agent.status agent/*".to_owned()));
    let named = plain.replace(
        r#""announcement":null"#,
        r#""announcement":null,"topics":"agent.status agent/*""#,
    );
    assert_eq!(serde_json::to_string(&plugin).unwrap(), named);
    assert_eq!(serde_json::from_str::<PluginPanel>(&named).unwrap(), plugin);
    let null = named.replace(r#""agent.status agent/*""#, "null");
    assert!(serde_json::from_str::<PluginPanel>(&null).is_err());
}

#[test]
fn only_a_gesture_that_sets_a_value_says_where_it_was_chosen() {
    let plain = r#"{"type":"set_selection","request":1,"space":"/w","key":"selected_issue","value":{"id":"1"},"reason":"gesture"}"#;
    let ClientMessage::SetSelection(set) = decode_client(plain).unwrap() else {
        panic!("a selection")
    };
    assert_eq!(set.chosen_in, None);
    let place = r#""chosen_in":{"panel":"issues","result_id":18446744073709551615,"row":999}"#;
    let placed = plain.replace(r#""gesture"}"#, &format!(r#""gesture",{place}}}"#));
    let message = decode_client(&placed).unwrap();
    let ClientMessage::SetSelection(set) = &message else {
        panic!("a selection")
    };
    let chosen = set.chosen_in.as_ref().unwrap();
    assert_eq!(
        (chosen.panel.as_str(), chosen.result_id, chosen.row),
        ("issues", u64::MAX, 999)
    );
    assert_eq!(serde_json::to_string(&message).unwrap(), placed);
    for bad in [
        placed.replace("gesture", "restore"),
        placed.replace(r#"{"id":"1"}"#, "null"),
        placed.replace(r#","row":999"#, ""),
        placed.replace(r#""row":999"#, r#""row":999,"more":1"#),
        plain.replace(r#""gesture"}"#, r#""gesture","chosen_in":null}"#),
    ] {
        assert!(decode_client(&bad).is_err(), "{bad}");
    }
}

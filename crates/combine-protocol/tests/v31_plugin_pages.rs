//! Protocol 31: what an approval says of a plugin that draws panels with its own code (#554).

use combine_protocol::*;

fn both_ways<T>(json: &str, value: &T)
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    assert_eq!(serde_json::to_string(value).unwrap(), json);
    assert_eq!(&serde_json::from_str::<T>(json).unwrap(), value);
}

#[test]
fn a_review_says_the_plugin_draws_panels() {
    both_ways(r#"{"type":"draws_panels"}"#, &ReviewNote::DrawsPanels {});
}

#[test]
fn the_panels_approved_together_say_whether_one_draws_its_own_page() {
    let updated = |pages| UpdatedPanels {
        panels: Vec::new(),
        more: 0,
        commands: Vec::new(),
        tools: Vec::new(),
        kinds: Vec::new(),
        pages,
    };
    for pages in [true, false] {
        both_ways(
            &format!(
                r#"{{"panels":[],"more":0,"commands":[],"tools":[],"kinds":[],"pages":{pages}}}"#
            ),
            &updated(pages),
        );
    }
    // As version 30 sent it: the app must not guess.
    let old = r#"{"panels":[],"more":0,"commands":[],"tools":[],"kinds":[]}"#;
    assert!(serde_json::from_str::<UpdatedPanels>(old).is_err());
}

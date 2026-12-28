//! Protocol 30: a shorter read of a web page, and `choose` by a name (#550).

mod common;

use combine_protocol::*;

fn both_ways<T>(json: &str, value: &T)
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    assert_eq!(serde_json::to_string(value).unwrap(), json);
    assert_eq!(&serde_json::from_str::<T>(json).unwrap(), value);
}

#[test]
fn a_read_says_what_it_wants() {
    both_ways(
        r#"{"type":"read","target":"test","visible":true,"text":false}"#,
        &PageTask::Read {
            target: PageTarget::Test,
            visible: true,
            text: false,
        },
    );
    // As version 29 asked: neither side guesses what is meant.
    let old = r#"{"type":"read","target":"test"}"#;
    assert!(serde_json::from_str::<PageTask>(old).is_err());
}

#[test]
fn choose_names_its_control_as_a_click_does() {
    let at = |at| PageStep::Choose {
        at,
        value: "Large".to_owned(),
    };
    both_ways(
        r#"{"type":"choose","at":{"text":"Size"},"value":"Large"}"#,
        &at(PageAt::Text {
            text: "Size".to_owned(),
        }),
    );
    both_ways(
        r#"{"type":"choose","at":{"control":4},"value":"Large"}"#,
        &at(PageAt::Control { control: 4 }),
    );
    let old = r#"{"type":"choose","control":4,"value":"Large"}"#;
    assert!(serde_json::from_str::<PageStep>(old).is_err());
}

#[test]
fn a_view_counts_the_controls_out_of_sight() {
    let view = |controls_out_of_sight| PageView {
        width: 500,
        height: 400,
        controls_out_of_sight,
        ..PageView::default()
    };
    both_ways(
        r#"{"text":"","controls":[],"controls_out_of_sight":692,"width":500,"height":400,"scroll_y":0,"scroll_height":0}"#,
        &view(692),
    );
    both_ways(
        r#"{"text":"","controls":[],"width":500,"height":400,"scroll_y":0,"scroll_height":0}"#,
        &view(0),
    );
}

/// The controls in sight come first, and every cut takes the last ones.
#[test]
fn what_is_cut_is_the_end_of_the_list() {
    let control = |control| PageControl {
        control,
        kind: "button".to_owned(),
        name: "\u{1}".repeat(PAGE_CONTROL_MAX_BYTES),
        value: None,
        disabled: false,
        x: 0,
        y: 0,
        width: 1,
        height: 1,
    };
    let mut report = PageReport {
        view: Some(PageView {
            controls: (1..=200).map(control).collect(),
            controls_more: 5,
            controls_out_of_sight: 7,
            ..PageView::default()
        }),
        ..PageReport::default()
    };
    let words = report.take_words();
    assert!(report.put_words(&words));
    let view = report.view.unwrap();
    let left: Vec<u32> = view
        .controls
        .iter()
        .map(|control| control.control)
        .collect();
    assert!(left.len() < 200);
    assert_eq!(
        left,
        (1..=u32::try_from(left.len()).unwrap()).collect::<Vec<_>>()
    );
    assert_eq!(view.controls_more, 205 - left.len() as u64);
    assert_eq!(view.controls_out_of_sight, 7);
}

#![cfg(feature = "test-support")]
//! The built-in Events panel placed from the picker (`create_and_place` of `combine@1/events`):
//! checked against its own schema with no space file read, and drawn as a `combine/log@1` log.
//! Over the running server with in-memory stores.

mod common;
mod daemon_support;
mod panel_support;
mod picker_support;

use combine_protocol::{ClientMessage, DaemonMessage, ErrorCode, GetPanelResult, Renderer};
use panel_support::ANSWER_WAIT;
use picker_support::Picker;
use serde_json::json;

/// The events plugin the picker offers.
const EVENTS: &str = "combine@1/events";

#[test]
fn an_events_panel_placed_from_the_picker_is_a_log_records_panel() {
    let mut picker = Picker::start();
    picker.watch();

    let request = picker.send_create(
        EVENTS,
        json!({"topics": "layout.changed"}),
        Some("Events"),
        None,
    );
    let mut created = None;
    let mut announced = None;
    picker
        .next_within(ANSWER_WAIT, |message| {
            match message {
                DaemonMessage::PanelCreated(reply) if reply.request == request => {
                    created = Some(reply.panel.clone());
                }
                DaemonMessage::Error(error) if error.request == Some(request) => {
                    panic!("refused: {error:?}")
                }
                DaemonMessage::Panels(panels) => {
                    for entry in &panels.panels {
                        let Some(plugin) = &entry.plugin else {
                            continue;
                        };
                        let Some(result) = &plugin.announcement else {
                            continue;
                        };
                        assert_eq!(entry.renderer, Renderer::Records);
                        assert_eq!(plugin.reference, EVENTS);
                        assert_eq!(result.record_type, "combine/log@1");
                        announced = Some((entry.id.clone(), result.result_id));
                    }
                }
                _ => {}
            }
            (created.is_some() && announced.is_some()).then_some(())
        })
        .expect("the panel was never created and announced with a result");
    let (id, result_id) = announced.unwrap();
    assert_eq!(created, Some(id.clone()));

    let request = picker.request();
    picker
        .client
        .send(&ClientMessage::GetPanelResult(GetPanelResult {
            request,
            space: picker.space.0.clone(),
            panel: id,
            result_id,
        }));
    let result = picker
        .next_within(ANSWER_WAIT, |message| match message {
            DaemonMessage::PanelResult(result) if result.request == request => Some(result.clone()),
            _ => None,
        })
        .expect("no panel_result");
    assert_eq!(result.descriptor.record_type, "combine/log@1");
    let body: serde_json::Value = serde_json::from_str(result.result.as_str()).unwrap();
    assert_eq!(body["type"], "combine/log@1");
}

#[test]
fn an_events_panel_with_bad_topics_is_refused_from_the_picker() {
    let mut picker = Picker::start();
    picker.watch();

    for topics in ["", "a  b"] {
        let error = picker
            .create(EVENTS, json!({"topics": topics}), None)
            .expect_err("the topics were accepted");
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{topics:?}");
        assert!(error.message.contains("topics"), "{}", error.message);
    }
    assert!(picker.rig.list_ids().is_empty());
}

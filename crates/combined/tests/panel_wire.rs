#![cfg(feature = "test-support")]
//! The `panels` and `panel` messages, and the trim that keeps a list within one frame.

use std::collections::BTreeMap;

use combine_protocol::{
    CreatedBy, DaemonMessage, ErrorCode, PanelError, PanelLifetime, PanelState, Panels, Renderer,
    RequestId, SkippedPanel, WireMessage,
};
use combined::core::{
    closed_summary, panel_reply, panel_summary, panels_loading, panels_message, pin_answer,
    PanelApiError, PanelList, PanelView, CLOSED_TRIMMED, PANELS_LOADING, PIN_UNDONE,
    SKIPPED_TRIMMED, TRIMMED_REASON,
};
use combined::model::{Lifetime, PanelBody, SpaceId, ViewPanelFile};

fn view(space: &SpaceId, id: &str, state: PanelState) -> PanelView {
    PanelView {
        space: space.clone(),
        id: id.to_owned(),
        lifetime: Lifetime::Persistent,
        file: ViewPanelFile {
            body: PanelBody::Static(Renderer::Markdown),
            title: Some("Title".to_owned()),
            idempotency_key: None,
            created_by: Some(CreatedBy::User),
            placement: None,
        },
        revision: 3,
        state,
        error: Some(PanelError {
            code: "bad".to_owned(),
            message: "broken".to_owned(),
            line: None,
            column: None,
            snippet: None,
        }),
        file_error: None,
        dropped: None,
        read_only: false,
    }
}

fn fits(panels: &Panels) -> bool {
    DaemonMessage::Panels(Panels {
        request: Some(RequestId(u64::MAX)),
        ..panels.clone()
    })
    .encode()
    .is_ok()
}

/// A 255-byte name of `"` and `\`, the two characters that escape to two bytes; `n` picks which.
fn worst_name(n: usize) -> String {
    let head: String = (0..9)
        .map(|bit| if n >> (8 - bit) & 1 == 1 { '\\' } else { '"' })
        .collect();
    format!("{head}{}", "\"".repeat(246))
}

fn worst_view(space: &SpaceId, n: usize) -> PanelView {
    let quote = |len: usize| "\"".repeat(len);
    let mut v = view(space, &worst_name(2 * n), PanelState::Failed);
    v.file.title = Some(quote(1_024));
    v.file.created_by = Some(CreatedBy::Agent {
        slot: Some(quote(256)),
    });
    v.revision = u64::MAX;
    v.error = Some(PanelError {
        code: "unsupported_diagram".to_owned(),
        message: "\u{1}".repeat(1_024),
        line: Some(u32::MAX),
        column: Some(u32::MAX),
        snippet: Some("\u{1}".repeat(1_024)),
    });
    v
}

fn worst_case() -> (SpaceId, PanelList) {
    let space = SpaceId("\"".repeat(1_024));
    let panels: Vec<PanelView> = (0..100).map(|n| worst_view(&space, n)).collect();
    let skipped = (0..256)
        .map(|n| SkippedPanel {
            panel: worst_name(2 * n + 1),
            reason: "\u{1}".repeat(256),
        })
        .collect();
    (
        space,
        PanelList {
            panels,
            closed: Vec::new(),
            skipped,
            error: None,
        },
    )
}

#[test]
fn a_worst_case_list_is_trimmed_to_one_frame() {
    let (space, list) = worst_case();
    assert_eq!(list.panels[0].id.len(), 255);
    assert_eq!(list.skipped[0].panel.len(), 255);
    let untrimmed = Panels {
        request: Some(RequestId(u64::MAX)),
        space: space.0.clone(),
        panels: list
            .panels
            .iter()
            .map(|view| panel_summary(view, None))
            .collect(),
        closed: Vec::new(),
        skipped: list.skipped.clone(),
        error: None,
    };
    assert!(!fits(&untrimmed), "the input must be too big for a frame");

    let message = panels_message(
        Some(RequestId(u64::MAX)),
        &space,
        list.clone(),
        &BTreeMap::new(),
    );
    assert!(DaemonMessage::Panels(message.clone()).encode().is_ok());
    assert!(!message.panels.is_empty());
    assert!(message.panels.len() < 100);
    let kept = message.panels.len();
    for (shown, view) in message.panels.iter().zip(&list.panels) {
        assert_eq!(shown.id, view.id);
    }
    let trimmed: Vec<&SkippedPanel> = message
        .skipped
        .iter()
        .filter(|s| s.reason == TRIMMED_REASON)
        .collect();
    assert_eq!(trimmed.len(), 100 - kept);
    for (skipped, view) in trimmed.iter().zip(&list.panels[kept..]) {
        assert_eq!(skipped.panel, view.id);
    }
    assert!(message.skipped.windows(2).all(|w| w[0].panel <= w[1].panel));
    assert_eq!(message.skipped.len(), 256 + 100 - kept);
    assert_eq!(message.error, None);
    assert_eq!(message.request, Some(RequestId(u64::MAX)));
}

#[test]
fn trimming_keeps_the_largest_prefix() {
    let (space, list) = worst_case();
    let message = panels_message(None, &space, list.clone(), &BTreeMap::new());
    let kept = message.panels.len();
    assert_eq!(message.request, None);
    // One more panel would not fit.
    let mut more = message.clone();
    more.panels.push(panel_summary(&list.panels[kept], None));
    more.skipped.retain(|s| s.panel != list.panels[kept].id);
    assert!(!fits(&more));
}

#[test]
fn trimming_is_deterministic() {
    let (space, list) = worst_case();
    let first = panels_message(Some(RequestId(1)), &space, list.clone(), &BTreeMap::new());
    let again = panels_message(Some(RequestId(1)), &space, list.clone(), &BTreeMap::new());
    assert_eq!(first, again);
    let other = panels_message(Some(RequestId(9)), &space, list, &BTreeMap::new());
    assert_eq!(
        Panels {
            request: Some(RequestId(1)),
            ..other
        },
        first
    );
}

#[test]
fn skipped_entries_are_dropped_only_when_needed() {
    let space = SpaceId("/work/app".to_owned());
    let skipped = |n: usize| SkippedPanel {
        panel: format!("{n:03}{}", "a".repeat(250)),
        reason: "\u{1}".repeat(256),
    };
    // 256 skipped entries and a few small panels fit one frame untouched.
    let small = PanelList {
        panels: vec![view(&space, "b", PanelState::Validated)],
        closed: Vec::new(),
        skipped: (0..256).map(skipped).collect(),
        error: Some("some folders were unreadable".to_owned()),
    };
    let message = panels_message(None, &space, small.clone(), &BTreeMap::new());
    assert_eq!(message.skipped, small.skipped);
    assert_eq!(message.panels.len(), 1);
    assert_eq!(message.error, small.error);

    // Skipped entries alone that overflow are cut to the largest prefix, with the error saying so.
    let huge: Vec<SkippedPanel> = (0..2_000)
        .map(|n| SkippedPanel {
            panel: format!("{n:04}{}", "a".repeat(250)),
            reason: "\u{1}".repeat(256),
        })
        .collect();
    let list = PanelList {
        panels: Vec::new(),
        closed: Vec::new(),
        skipped: huge.clone(),
        error: Some("first".to_owned()),
    };
    let message = panels_message(None, &space, list, &BTreeMap::new());
    assert!(fits(&message));
    let m = message.skipped.len();
    assert!(m > 0 && m < huge.len());
    assert_eq!(message.skipped, huge[..m]);
    assert_eq!(message.error, Some(format!("first; {SKIPPED_TRIMMED}")));
    let mut one_more = message.clone();
    one_more.skipped.push(huge[m].clone());
    assert!(!fits(&one_more));

    let list = PanelList {
        panels: Vec::new(),
        closed: Vec::new(),
        skipped: huge,
        error: None,
    };
    assert_eq!(
        panels_message(None, &space, list, &BTreeMap::new()).error,
        Some(SKIPPED_TRIMMED.to_owned())
    );
}

#[test]
fn a_trimmed_panel_sorts_before_a_folder_with_its_id() {
    let (space, mut list) = worst_case();
    let id = list.panels[99].id.clone();
    list.skipped.push(SkippedPanel {
        panel: id.clone(),
        reason: "no panel.json".to_owned(),
    });
    list.skipped.sort_by(|a, b| a.panel.cmp(&b.panel));
    let message = panels_message(None, &space, list, &BTreeMap::new());
    let same: Vec<&str> = message
        .skipped
        .iter()
        .filter(|s| s.panel == id)
        .map(|s| s.reason.as_str())
        .collect();
    assert_eq!(same, vec![TRIMMED_REASON, "no panel.json"]);
}

#[test]
fn removed_panels_are_not_listed_and_the_rest_are_sorted() {
    let space = SpaceId("/work/app".to_owned());
    let list = PanelList {
        panels: vec![
            view(&space, "b", PanelState::Validated),
            view(&space, "gone", PanelState::Removed),
            view(&space, "a", PanelState::Failed),
        ],
        closed: Vec::new(),
        skipped: Vec::new(),
        error: None,
    };
    let message = panels_message(Some(RequestId(7)), &space, list, &BTreeMap::new());
    let ids: Vec<&str> = message.panels.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, vec!["a", "b"]);
    assert_eq!(message.request, Some(RequestId(7)));
    assert!(message.panels[0].error.is_some());
    assert!(message.panels[1].error.is_none());
}

#[test]
fn panels_lists_closed_panels_sorted_by_id_and_not_in_panels() {
    let space = SpaceId("/work/app".to_owned());
    let mut untitled = view(&space, "b", PanelState::Removed);
    untitled.file.title = None;
    untitled.file.body = PanelBody::Static(Renderer::Mermaid);
    let list = PanelList {
        panels: vec![
            view(&space, "z", PanelState::Validated),
            view(&space, "c", PanelState::Removed),
            untitled.clone(),
        ],
        closed: vec![view(&space, "c", PanelState::Removed), untitled],
        skipped: Vec::new(),
        error: None,
    };
    let message = panels_message(Some(RequestId(7)), &space, list.clone(), &BTreeMap::new());
    let panels: Vec<&str> = message.panels.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(panels, ["z"]);
    let closed: Vec<(&str, Option<&str>, Renderer)> = message
        .closed
        .iter()
        .map(|p| (p.id.as_str(), p.title.as_deref(), p.renderer))
        .collect();
    assert_eq!(
        closed,
        [
            ("b", None, Renderer::Mermaid),
            ("c", Some("Title"), Renderer::Markdown)
        ]
    );
    assert_eq!(message.closed[1], closed_summary(&list.closed[0]));
    assert_eq!(message.error, None);
    assert!(panels_loading(None, &space).closed.is_empty());
}

fn closed_view(space: &SpaceId, n: usize) -> PanelView {
    let mut closed = view(
        space,
        &format!("{n:04}{}", "a".repeat(250)),
        PanelState::Removed,
    );
    closed.file.title = Some("\"".repeat(1_024));
    closed
}

#[test]
fn a_list_too_large_for_one_frame_cuts_closed_panels_first() {
    let space = SpaceId("/work/app".to_owned());
    let panels: Vec<PanelView> = (0..3)
        .map(|n| view(&space, &format!("p{n}"), PanelState::Validated))
        .collect();
    let closed: Vec<PanelView> = (0..600).map(|n| closed_view(&space, n)).collect();
    for error in [None, Some("first".to_owned())] {
        let list = PanelList {
            panels: panels.clone(),
            closed: closed.clone(),
            skipped: Vec::new(),
            error: error.clone(),
        };
        let message = panels_message(None, &space, list, &BTreeMap::new());

        assert!(fits(&message));
        assert_eq!(message.panels.len(), 3);
        assert!(message.skipped.is_empty());
        let kept = message.closed.len();
        assert!(kept > 0 && kept < closed.len(), "kept {kept}");
        for (shown, view) in message.closed.iter().zip(&closed) {
            assert_eq!(*shown, closed_summary(view));
        }
        let expected = match error {
            Some(error) => format!("{error}; {CLOSED_TRIMMED}"),
            None => CLOSED_TRIMMED.to_owned(),
        };
        assert_eq!(message.error, Some(expected));
        let mut one_more = message.clone();
        one_more.closed.push(closed_summary(&closed[kept]));
        assert!(!fits(&one_more));
    }
}

#[test]
fn when_no_closed_panel_fits_the_panel_trim_keeps_both_notes() {
    let (space, mut list) = worst_case();
    list.closed = vec![closed_view(&space, 1)];
    let message = panels_message(None, &space, list.clone(), &BTreeMap::new());
    assert!(fits(&message));
    assert!(message.closed.is_empty());
    assert!(!message.panels.is_empty() && message.panels.len() < 100);
    assert_eq!(message.error, Some(CLOSED_TRIMMED.to_owned()));

    let space = SpaceId("/work/app".to_owned());
    let list = PanelList {
        panels: vec![view(&space, "p", PanelState::Validated)],
        closed: vec![view(&space, "c", PanelState::Removed)],
        skipped: (0..2_000)
            .map(|n| SkippedPanel {
                panel: format!("{n:04}{}", "a".repeat(250)),
                reason: "\u{1}".repeat(256),
            })
            .collect(),
        error: None,
    };
    let message = panels_message(None, &space, list, &BTreeMap::new());
    assert!(fits(&message));
    assert!(message.closed.is_empty());
    assert!(message.panels.is_empty());
    assert!(!message.skipped.is_empty());
    assert_eq!(
        message.error,
        Some(format!("{CLOSED_TRIMMED}; {SKIPPED_TRIMMED}"))
    );
}

#[test]
fn a_summary_carries_the_views_lifetime() {
    let space = SpaceId("/work/app".to_owned());
    let mut v = view(&space, "p", PanelState::Validated);
    assert_eq!(panel_summary(&v, None).lifetime, PanelLifetime::Persistent);
    v.lifetime = Lifetime::Scratch;
    assert_eq!(panel_summary(&v, None).lifetime, PanelLifetime::Scratch);
}

#[test]
fn error_is_set_only_while_failed() {
    let space = SpaceId("/work/app".to_owned());
    for state in [
        PanelState::Validating,
        PanelState::Fetching,
        PanelState::Validated,
        PanelState::ValidatedParserOnly,
        PanelState::Untrusted,
    ] {
        let v = view(&space, "p", state);
        assert_eq!(panel_summary(&v, None).error, None);
        assert_eq!(panel_reply(RequestId(1), &v, "src").unwrap().error, None);
    }
    let failed = view(&space, "p", PanelState::Failed);
    assert_eq!(panel_summary(&failed, None).error, failed.error);
    let reply = panel_reply(RequestId(4), &failed, "src").unwrap();
    assert_eq!(reply.error, failed.error);
    assert_eq!(
        (
            reply.request,
            reply.space.as_str(),
            reply.id.as_str(),
            reply.revision
        ),
        (RequestId(4), "/work/app", "p", 3)
    );
    assert_eq!(
        (reply.renderer, reply.source.as_str()),
        (Renderer::Markdown, "src")
    );
}

const RECORDS_FILE_TEXT: &str = r#"{"descriptor":{"record_type":"combine/log@1","columns":null,"x_axis":null},"result":{"type":"combine/log@1","records":[{"text":"hello"}]}}"#;

fn records_view(space: &SpaceId, state: PanelState) -> PanelView {
    let mut records = view(space, "log", state);
    records.file.body = PanelBody::Static(Renderer::Records);
    records.lifetime = Lifetime::Scratch;
    records
}

#[test]
fn a_validated_records_panels_reply_carries_its_descriptor_and_raw_result() {
    let space = SpaceId("/work/app".to_owned());
    let validated = records_view(&space, PanelState::Validated);
    let reply = panel_reply(RequestId(5), &validated, RECORDS_FILE_TEXT).unwrap();
    assert_eq!(
        (reply.renderer, reply.source.as_str()),
        (Renderer::Records, "")
    );
    assert_eq!(reply.descriptor.unwrap().record_type, "combine/log@1");
    assert_eq!(
        reply.result.unwrap().as_str(),
        r#"{"type":"combine/log@1","records":[{"text":"hello"}]}"#
    );
    assert_eq!(panel_summary(&validated, None).renderer, Renderer::Records);
    assert_eq!(panel_summary(&validated, None).plugin, None);
    assert_eq!(closed_summary(&validated).renderer, Renderer::Records);
}

#[test]
fn a_records_panel_that_isnt_validated_has_no_result() {
    let space = SpaceId("/work/app".to_owned());
    let failed = records_view(&space, PanelState::Failed);
    let reply = panel_reply(RequestId(5), &failed, "").unwrap();
    assert_eq!((reply.descriptor, reply.result), (None, None));
    assert_eq!(reply.error, failed.error);
    let validating = records_view(&space, PanelState::Validating);
    let reply = panel_reply(RequestId(5), &validating, RECORDS_FILE_TEXT).unwrap();
    assert_eq!((reply.descriptor, reply.result), (None, None));
    assert_eq!(reply.source, "");
}

#[test]
fn the_loading_message_has_no_panels() {
    let space = SpaceId("/work/app".to_owned());
    let message = panels_loading(Some(RequestId(2)), &space);
    assert_eq!(message.error.as_deref(), Some(PANELS_LOADING));
    assert!(message.panels.is_empty() && message.skipped.is_empty());
    assert_eq!(message.request, Some(RequestId(2)));
}

#[test]
fn pin_answer_maps_every_outcome() {
    let space = SpaceId("/work".to_owned());
    let request = RequestId(7);
    let error_of = |message: DaemonMessage| match message {
        DaemonMessage::Error(error) => {
            assert_eq!(error.request, Some(request));
            assert_eq!(error.attachment, None);
            (error.code, error.message)
        }
        other => panic!("expected an error, got {other:?}"),
    };

    let pinned = view(&space, "p", PanelState::Validated);
    match pin_answer(request, &space, "p", Ok(pinned.clone())) {
        DaemonMessage::PanelPinned(answer) => {
            assert_eq!(
                (answer.request, answer.space.as_str(), answer.panel.as_str()),
                (request, "/work", "p")
            );
        }
        other => panic!("expected panel_pinned, got {other:?}"),
    }

    let removed = view(&space, "p", PanelState::Removed);
    assert_eq!(
        error_of(pin_answer(request, &space, "p", Ok(removed))),
        (
            ErrorCode::InvalidRequest,
            PanelApiError::Removed { id: "p".to_owned() }.to_string()
        )
    );

    let mut undone = pinned.clone();
    undone.lifetime = Lifetime::Scratch;
    assert_eq!(
        error_of(pin_answer(request, &space, "p", Ok(undone.clone()))),
        (ErrorCode::InvalidRequest, PIN_UNDONE.to_owned())
    );
    undone.file_error = Some("Couldn't pin: no room".to_owned());
    assert_eq!(
        error_of(pin_answer(request, &space, "p", Ok(undone))),
        (
            ErrorCode::InvalidRequest,
            "Couldn't pin: no room".to_owned()
        )
    );

    for (error, code) in [
        (PanelApiError::UnknownSpace, ErrorCode::UnknownSpace),
        (
            PanelApiError::UnknownPanel { id: "p".to_owned() },
            ErrorCode::UnknownPanel,
        ),
        (PanelApiError::ReadOnly, ErrorCode::InvalidRequest),
        (
            PanelApiError::NotScratch { id: "p".to_owned() },
            ErrorCode::InvalidRequest,
        ),
    ] {
        let text = error.to_string();
        assert_eq!(
            error_of(pin_answer(request, &space, "p", Err(error))),
            (code, text)
        );
    }
}

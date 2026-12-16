#![cfg(feature = "test-support")]
//! View emission through a private daemon socket, using existing-form plugin Views.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;
mod plugin_support;

use std::time::Duration;

use combine_protocol::{
    ClientMessage, DaemonMessage, EmitEvent, ErrorCode, ErrorMessage, EventEmitted, EventPayload,
    PageRequestedOutcome, PanelState, RequestId, RequestPage, ResultAnnouncement, SelectionJson,
    SelectionReason, SetSelection, WireMessage,
};
use combined::core::{RecordType, RecordTypeRegistry};
use combined::model::{EventSource, Provenance, Scope};
use combined::ports::LoaderEngineError;
use combined::testing::{FixedHostTrust, WireClient};
use panel_support::watch_panels;
use plugin_support::{World, LOADER};
use serde_json::{json, Value};

// The shared ANSWER_WAIT lands when this slice is reconciled with #375.
const ANSWER_WAIT: Duration = Duration::from_secs(60);
const TOPIC: &str = "plugin/cards/chosen";
const OTHER_TOPIC: &str = "plugin/filler/chosen";
const KIND: &str = r#"{"version":1,"title":"Card","record":"combine/issue@1",
  "paging":{"mode":"append","key":"/ref"},"view":{"node":"table","paging":"infinite",
  "columns":[{"label":"Title","cell":{"node":"text","value":"{/title}"}}]}}"#;
const PAYLOAD: &str = "{\n  \"id\": 7\n}";

fn declaration(description: &str) -> Value {
    json!({
        "description": description,
        "emitters": ["view"],
        "schema": {"type":"object","required":["id"],"additionalProperties":false,
            "properties":{"id":{"type":"integer"}}}
    })
}

fn install_provider(trust: &FixedHostTrust, description: &str) -> String {
    let manifest = json!({"version":1,"name":"cards","release":"1.0.0",
        "kinds":["card","fallback"],"panels":{},"events":{"chosen":declaration(description)}});
    trust.install(
        Scope::Host,
        &[
            ("plugin.json", &manifest.to_string()),
            ("kinds/card.json", KIND),
            (
                "kinds/fallback.json",
                r#"{"version":1,"title":"Fallback","record":"combine/issue@1","view":{}}"#,
            ),
        ],
    )
}

fn world() -> World {
    let world = World::start();
    install_provider(&world.trust, "Chosen");
    let definition = RecordTypeRegistry::shipped().unwrap();
    let selection_schema = &definition.schema(RecordType::Issue).json()["properties"]["ref"];
    let setter = json!({"version":1,"title":"Picker","record":"combine/issue@1","view":{},
        "selection":{"sets":"selected_issue","value":"/ref","schema":selection_schema}});
    let filler = json!({"version":1,"name":"filler","release":"1.0.0",
        "kinds":["picker"],
        "panels":{
            "list":{"title":"List","kind":"cards@1/card","loader":"l.js"},
            "builtin":{"title":"Issues","kind":"combine@1/issue-list","loader":"l.js"},
            "fallback":{"title":"Fallback","kind":"cards@1/fallback","loader":"l.js"},
            "picker":{"title":"Picker","kind":"filler@1/picker","loader":"l.js"},
            "selected":{"title":"Selected","kind":"cards@1/card","reads":["filler@1/picker"],"loader":"l.js"}
        },
        "events":{"chosen":declaration("Wrong owner")}});
    world.trust.install(
        Scope::Host,
        &[
            ("plugin.json", &filler.to_string()),
            ("l.js", LOADER),
            ("kinds/picker.json", &setter.to_string()),
        ],
    );
    world
}

fn page(id: &str, next_cursor: Option<&str>) -> String {
    json!({
        "type":"combine/issue@1",
        "records":[{
            "ref":{"backend":"github","site":"github.com","scope":"demo/project","id":id},
            "title":"Issue","state":"Open","native_state":"open","url":"https://example.test/issue",
            "assignees":[],"labels":[],"updated_at":"2023-11-14T22:13:20.000Z"
        }],
        "page":{"next_cursor":next_cursor,"truncated":false},
        "as_of":"2023-11-14T22:13:20.500Z"
    })
    .to_string()
}

fn offered(
    world: &World,
    panel: &str,
    matches: impl Fn(&ResultAnnouncement) -> bool,
) -> ResultAnnouncement {
    world
        .next(&world.client, ANSWER_WAIT, |message| {
            let DaemonMessage::Panels(list) = message else {
                return None;
            };
            list.panels
                .iter()
                .find(|entry| entry.id == panel)?
                .plugin
                .as_ref()?
                .announcement
                .as_ref()
                .filter(|draw| matches(draw))
                .cloned()
        })
        .expect("the answered watch offers the expected draw")
}

fn first_draw(world: &mut World, panel_type: &str, text: &str) -> (String, ResultAnnouncement) {
    world.panel("issues", panel_type);
    world.watch_entry("issues", |entry| {
        entry.state == combine_protocol::PanelState::Untrusted
    });
    let approval = world.approve_directly("issues");
    assert!(world.engine.wait_for_runs(1), "approved fill runs");
    world.finish(0, text);
    (approval, offered(world, "issues", |_| true))
}

fn request(
    world: &World,
    id: u64,
    draw: &ResultAnnouncement,
    topic: &str,
    payload: &str,
) -> EmitEvent {
    EmitEvent {
        request: RequestId(id),
        space: world.space.0.clone(),
        panel: "issues".to_owned(),
        result_id: draw.later_pages.last().copied().unwrap_or(draw.result_id),
        target_generation: draw.target_generation,
        topic: topic.to_owned(),
        payload: EventPayload::new(payload).unwrap(),
    }
}

fn answer(
    world: &World,
    client: &WireClient,
    request: RequestId,
) -> Result<EventEmitted, ErrorMessage> {
    world
        .next(client, ANSWER_WAIT, |message| match message {
            DaemonMessage::EventEmitted(answer) if answer.request == request => {
                Some(Ok(answer.clone()))
            }
            DaemonMessage::Error(error) if error.request == Some(request) => {
                assert_eq!(error.attachment, None);
                Some(Err(error.clone()))
            }
            _ => None,
        })
        .expect("the daemon replies to the emit request")
}

fn ask(world: &mut World, emit: EmitEvent) -> Result<EventEmitted, ErrorMessage> {
    let request = emit.request;
    world.client.send(&ClientMessage::EmitEvent(emit));
    answer(world, &world.client, request)
}

fn later_page(world: &mut World, run: usize, cursor: &str, text: &str) -> ResultAnnouncement {
    let request = world.request();
    world.client.send(&ClientMessage::RequestPage(RequestPage {
        request,
        space: world.space.0.clone(),
        panel: "issues".to_owned(),
        cursor: cursor.to_owned(),
    }));
    assert!(world.engine.wait_for_runs(run + 1), "the page run starts");
    world.finish(run, text);
    let id = world
        .next(&world.client, ANSWER_WAIT, |message| match message {
            DaemonMessage::PageRequested(reply) if reply.request == request => {
                match reply.outcome {
                    PageRequestedOutcome::Published { result_id } => Some(result_id),
                    ref other => panic!("later page did not publish: {other:?}"),
                }
            }
            _ => None,
        })
        .expect("the page request is answered");
    // Page replies and pushes can arrive in either order. Read the settled assembly
    // in a same-space watch renewal.
    let offer = world.rewatch().1;
    let draw = plugin_support::entry(&offer, "issues")
        .plugin
        .as_ref()
        .unwrap()
        .announcement
        .clone()
        .expect("the later page was offered");
    assert_eq!(draw.later_pages.last().copied(), Some(id));
    draw
}

#[test]
fn an_offered_view_emits_as_the_kind_provider_not_the_filling_plugin() {
    let mut world = world();
    let (_, draw) = first_draw(&mut world, "filler@1/list", &page("1", None));
    let denied = request(&world, 701, &draw, OTHER_TOPIC, PAYLOAD);
    let refusal =
        ask(&mut world, denied).expect_err("a filling plugin cannot lend topic authority");
    assert_eq!(refusal.code, ErrorCode::InvalidRequest);
    assert_eq!(refusal.message, "the panel's View can't emit that topic");

    let ring = world.rig.events(&world.space, None);
    let before = ring.events.last().unwrap().seq;
    let emit = request(&world, 702, &draw, TOPIC, PAYLOAD);
    let receipt = ask(&mut world, emit).unwrap();
    assert_eq!(receipt.space, world.space.0);
    assert_eq!(receipt.cursor.epoch, ring.epoch.unwrap());
    assert_eq!(receipt.cursor.seq, before + 1);

    let appended = world.rig.events(&world.space, None);
    let event = appended.events.last().unwrap();
    assert_eq!(event.seq, receipt.cursor.seq);
    assert_eq!(event.topic, TOPIC);
    assert_eq!(event.payload, PAYLOAD);
    assert_eq!(event.provenance, Provenance::Gesture);
    assert!(event.cause.is_none());
    let EventSource::Panel { panel, connection } = &event.source else {
        panic!("unexpected event source: {:?}", event.source);
    };
    assert_eq!(panel, "issues");
    assert_eq!(
        serde_json::from_str::<Value>(&event.source_json()).unwrap(),
        json!({"type":"panel","panel":"issues","connection":connection})
    );
    assert_eq!(combined::core::event_from(event), None);
    assert!(combined::core::event_line(event, 4_096).contains(&format!(
        "from panel \"issues\" on connection {connection}, provenance gesture:"
    )));
    assert!(!appended
        .events
        .iter()
        .any(|event| event.topic == OTHER_TOPIC));
}

#[test]
fn shared_assembly_uses_only_the_current_tail_and_accepts_omitted_generation() {
    let mut world = world();
    let (_, base) = first_draw(&mut world, "filler@1/list", &page("1", Some("c2")));
    let tail = later_page(&mut world, 1, "c2", &page("2", Some("c3")));
    let current = later_page(&mut world, 2, "c3", &page("3", None));
    assert_eq!(current.result_id, base.result_id);
    assert_eq!(current.target_generation, base.target_generation);
    assert_eq!(current.later_pages.len(), 2);
    let mut other = world.rig.client();
    let emit = request(&world, 703, &current, TOPIC, PAYLOAD);
    other.send(&ClientMessage::EmitEvent(emit.clone()));
    assert_eq!(
        answer(&world, &other, emit.request).unwrap_err().code,
        ErrorCode::InvalidRequest
    );
    watch_panels(&mut other, &world.space, 704);
    let wrong_generation = EmitEvent {
        target_generation: Some(0),
        ..emit.clone()
    };
    assert_eq!(
        ask(&mut world, wrong_generation).unwrap_err().code,
        ErrorCode::ResultGone
    );
    for draw in [&base, &tail] {
        let stale = request(&world, 705, draw, TOPIC, PAYLOAD);
        assert_eq!(
            ask(&mut world, stale).unwrap_err().code,
            ErrorCode::ResultGone
        );
    }
    let emit = EmitEvent {
        target_generation: None,
        ..emit
    };
    let first = ask(&mut world, emit.clone()).unwrap();
    other.send(&ClientMessage::EmitEvent(emit.clone()));
    let second =
        answer(&world, &other, emit.request).expect("the shared draw is offered to both watchers");
    assert_eq!(second.cursor.seq, first.cursor.seq + 1);
    let ring = world.rig.events(&world.space, None);
    let sources: Vec<_> = ring
        .events
        .iter()
        .filter(|event| event.topic == TOPIC)
        .map(|event| &event.source)
        .collect();
    assert_eq!(sources.len(), 2);
    assert_ne!(
        sources[0], sources[1],
        "the daemon stamps the actual connection"
    );
}

#[test]
fn an_accepted_provider_replacement_retires_base_and_tail_even_after_failure_and_restore() {
    let mut world = world();
    let (approval, base) = first_draw(&mut world, "filler@1/list", &page("1", Some("c2")));
    let paged = later_page(&mut world, 1, "c2", &page("2", None));
    let provider_b = install_provider(&world.trust, "Replacement");
    assert!(
        world.engine.wait_for_runs(3),
        "only the provider changed, but the first page must rerun"
    );
    let stale_base = request(&world, 705, &base, TOPIC, PAYLOAD);
    let stale_tail = request(&world, 706, &paged, TOPIC, PAYLOAD);
    for stale in [&stale_base, &stale_tail] {
        assert_eq!(
            ask(&mut world, stale.clone()).unwrap_err().code,
            ErrorCode::ResultGone
        );
    }
    world.engine.finish(
        2,
        Err(LoaderEngineError::Unavailable(
            "fixture replacement failed".to_owned(),
        )),
    );
    world.entry_until("issues", |entry| entry.state == PanelState::Failed);
    assert_eq!(
        ask(&mut world, stale_tail.clone()).unwrap_err().code,
        ErrorCode::ResultGone
    );

    let provider_a = install_provider(&world.trust, "Chosen");
    assert_ne!(provider_a, provider_b);
    assert!(
        world.engine.wait_for_runs(4),
        "restoring bytes is a new run, not authority for an old draw"
    );
    world.finish(3, &page("3", None));
    let current = offered(&world, "issues", |draw| draw.result_id != base.result_id);
    assert!(current.later_pages.is_empty());
    assert_eq!(world.wait_manifest("issues").manifest_hash, approval);
    assert_eq!(
        ask(&mut world, stale_base).unwrap_err().code,
        ErrorCode::ResultGone
    );
    assert_eq!(
        ask(&mut world, stale_tail).unwrap_err().code,
        ErrorCode::ResultGone
    );
    let emit = request(&world, 707, &current, TOPIC, PAYLOAD);
    assert!(ask(&mut world, emit).is_ok());
    assert_eq!(
        world
            .rig
            .events(&world.space, None)
            .events
            .iter()
            .filter(|event| event.topic == TOPIC)
            .count(),
        1
    );
}

#[test]
fn dependent_draw_requires_its_own_answered_watch_and_exact_generation() {
    let mut world = world();
    world.panel("picker", "filler@1/picker");
    world.panel("issues", "filler@1/selected");
    world.watch_entry("issues", |entry| entry.state == PanelState::Untrusted);
    world.approve_directly("picker");
    world.approve_directly("issues");
    assert!(world.engine.wait_for_runs(1));
    world.finish(0, "[]");
    world
        .client
        .send(&ClientMessage::SetSelection(SetSelection {
            request: RequestId(708),
            space: world.space.0.clone(),
            key: "selected_issue".to_owned(),
            value: SelectionJson::new(
                r#"{"backend":"github","site":"github.com","scope":"demo/project","id":"7"}"#
                    .to_owned(),
            )
            .unwrap(),
            reason: SelectionReason::Gesture,
            expected: None,
        }));
    assert!(
        world.engine.wait_for_runs(2),
        "selection starts the dependent run"
    );
    world.finish(1, &page("7", None));
    let draw = offered(&world, "issues", |_| true);
    let emit = request(&world, 709, &draw, TOPIC, PAYLOAD);
    assert!(emit.target_generation.is_some());
    let mut other = world.rig.client();
    watch_panels(&mut other, &world.space, 710);
    other.send(&ClientMessage::EmitEvent(emit.clone()));
    assert_eq!(
        answer(&world, &other, emit.request).unwrap_err().code,
        ErrorCode::ResultGone
    );
    for generation in [None, Some(0)] {
        let wrong = EmitEvent {
            target_generation: generation,
            ..emit.clone()
        };
        assert_eq!(
            ask(&mut world, wrong).unwrap_err().code,
            ErrorCode::ResultGone
        );
    }
    assert!(ask(&mut world, emit).is_ok());
}

#[test]
fn only_an_authored_plugin_view_can_emit_not_a_builtin_or_default_draw() {
    for (panel_type, text) in [
        ("filler@1/builtin", page("1", None)),
        ("filler@1/fallback", "[]".to_owned()),
    ] {
        let mut world = world();
        let (_, draw) = first_draw(&mut world, panel_type, &text);
        let emit = request(&world, 711, &draw, TOPIC, PAYLOAD);
        let refusal = ask(&mut world, emit).unwrap_err();
        assert_eq!(refusal.code, ErrorCode::InvalidRequest);
        assert_eq!(refusal.message, "the panel's View can't emit events");
    }
}

fn send_raw_payload(world: &mut World, emit: &EmitEvent, payload: &str) {
    let encoded = ClientMessage::EmitEvent(emit.clone()).encode().unwrap();
    let prefix = std::str::from_utf8(&encoded[5..])
        .unwrap()
        .strip_suffix("{}}")
        .unwrap();
    let text = format!("{prefix}{payload}}}");
    let mut frame = u32::try_from(text.len() + 1)
        .unwrap()
        .to_be_bytes()
        .to_vec();
    frame.push(1);
    frame.extend_from_slice(text.as_bytes());
    world.client.send_bytes(&frame);
}

#[test]
fn semantic_payload_refusals_are_correlated_and_spend_no_sequence() {
    let mut world = world();
    let (_, draw) = first_draw(&mut world, "filler@1/list", &page("1", None));
    let before = world
        .rig
        .events(&world.space, None)
        .events
        .last()
        .unwrap()
        .seq;
    let deep = format!("{{\"id\":{}0{}}}", "[".repeat(32), "]".repeat(32));
    let oversized = format!(r#"{{"id":"{}"}}"#, "é".repeat(8192));
    for (n, raw) in [
        "null",
        "[]",
        "1",
        r#""{\"id\":7}""#,
        r#"{"id":7,"id":8}"#,
        r#"{"id":1e400}"#,
        &deep,
        r#"{"id":"wrong-schema"}"#,
        &oversized,
    ]
    .into_iter()
    .enumerate()
    {
        let emit = request(&world, 720 + n as u64, &draw, TOPIC, "{}");
        send_raw_payload(&mut world, &emit, raw);
        let error = answer(&world, &world.client, emit.request).unwrap_err();
        let expected = if raw == oversized {
            "event payload exceeds 16384 bytes"
        } else {
            "invalid event payload"
        };
        assert_eq!(
            (error.code, error.message.as_str()),
            (ErrorCode::InvalidRequest, expected)
        );
    }
    let emit = request(&world, 730, &draw, TOPIC, PAYLOAD);
    assert_eq!(ask(&mut world, emit).unwrap().cursor.seq, before + 1);
}

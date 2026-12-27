#![cfg(feature = "test-support")]
//! The `panels` and `panel` messages, and the trim that keeps a list within one frame.

use std::collections::BTreeMap;

use combine_protocol::{
    CreatedBy, DaemonMessage, ErrorCode, FollowedFile, Panel, PanelError, PanelLifetime, PanelPart,
    PanelState, Panels, ParamType, PluginAvailability, PluginScope, Renderer, RequestId,
    ScalarValue, SettingsState, SkippedPanel, StringFormat, WireMessage,
};
use combined::core::{
    closed_summary, panel_part, panel_reply, panel_summary, panels_loading, panels_message,
    pin_answer, space_plugins, ListedAvailability, ListedPlugin, ListedType, PanelApiError,
    PanelList, PanelView, SettingsView, SpaceListing, CLOSED_TRIMMED, PANELS_LOADING, PART_REFUSED,
    PIN_UNDONE, PLUGINS_TRIMMED_REASON, PLUGINS_UNFRAMEABLE, SKIPPED_TRIMMED, TRIMMED_REASON,
};
use combined::model::{
    parse_plugin_manifest, FollowedPath, Lifetime, PanelBody, Release, Scope, SpaceId,
    ViewPanelFile,
};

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
        followed_problem: None,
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

const RICH_PLUGIN: &str = r#"{"version":1,"name":"jira","release":"1.2.0","capabilities":{"cli":[]},
"panels":{"issues":{"title":"Issues","produces":"combine/issue@1","loader":"l.js",
 "params":{"type":"object","additionalProperties":false,"required":["project"],"properties":{
  "project":{"type":"string","title":"Project","description":"The key","pattern":"^[A-Z]+$",
   "minLength":2,"maxLength":8,"x-combine-setting":"jira.project"},
  "since":{"type":"string","format":"date-time"},
  "home":{"type":"string","format":"uri","enum":["https://a.example","https://b.example"]},
  "limit":{"type":"integer","minimum":1,"maximum":500,"default":100},
  "ratio":{"type":"number","const":0.5},
  "live":{"type":"boolean","default":true}}}}}}"#;

fn listed_type() -> ListedType {
    let manifest = parse_plugin_manifest(RICH_PLUGIN.as_bytes()).unwrap();
    let panel = &manifest.panels["issues"];
    ListedType {
        reference: "jira@1/issues".to_owned(),
        panel_type: "issues".to_owned(),
        title: panel.title.clone(),
        produces: panel.produces.clone().unwrap_or_default(),
        fills: None,
        params: panel.params.clone(),
    }
}

fn listed_plugin(name: &str, types: Vec<ListedType>) -> ListedPlugin {
    ListedPlugin {
        name: name.to_owned(),
        major: 1,
        release: Release {
            major: 1,
            minor: 2,
            patch: 0,
        },
        scope: Scope::Host,
        description: Some("about it".to_owned()),
        availability: ListedAvailability::Available,
        message: None,
        types,
    }
}

fn listing(plugins: Vec<ListedPlugin>) -> SpaceListing {
    SpaceListing {
        plugins,
        settings: SettingsView::Loaded(BTreeMap::from([(
            "jira.project".to_owned(),
            serde_json::json!("ABC"),
        )])),
    }
}

fn plugins_of(message: DaemonMessage) -> combine_protocol::SpacePlugins {
    match message {
        DaemonMessage::SpacePlugins(plugins) => plugins,
        other => panic!("not a space_plugins: {other:?}"),
    }
}

#[test]
fn space_plugins_maps_the_listing_and_its_parameters() {
    let space = SpaceId("/work/p".to_owned());
    let message = space_plugins(
        Some(RequestId(7)),
        &space,
        &listing(vec![listed_plugin("jira", vec![listed_type()])]),
    );
    assert!(message.encode().is_ok());
    let plugins = plugins_of(message);
    assert_eq!(plugins.request, Some(RequestId(7)));
    assert_eq!(plugins.space, "/work/p");
    assert!(plugins.skipped.is_empty());
    assert_eq!(plugins.settings.state, SettingsState::Loaded);
    assert_eq!(
        plugins.settings.values["jira.project"],
        ScalarValue::String("ABC".to_owned())
    );
    let entry = &plugins.plugins[0];
    assert_eq!(
        (entry.name.as_str(), entry.major, entry.release.as_str()),
        ("jira", 1, "1.2.0")
    );
    assert_eq!(entry.scope, PluginScope::Host);
    assert_eq!(entry.availability, PluginAvailability::Available);
    assert_eq!(entry.message, None);
    let kind = &entry.types[0];
    assert_eq!(kind.reference, "jira@1/issues");
    let names: Vec<&str> = kind.params.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        ["home", "limit", "live", "project", "ratio", "since"]
    );
    let param = |name: &str| kind.params.iter().find(|p| p.name == name).unwrap();
    let project = param("project");
    assert!(project.required);
    assert_eq!(project.kind, ParamType::String);
    assert_eq!(project.setting.as_deref(), Some("jira.project"));
    assert_eq!(project.pattern.as_deref(), Some("^[A-Z]+$"));
    assert_eq!((project.min_length, project.max_length), (Some(2), Some(8)));
    assert_eq!(project.title.as_deref(), Some("Project"));
    assert!(!param("limit").required);
    assert_eq!(
        param("limit").default,
        Some(ScalarValue::Number(100.into()))
    );
    assert_eq!(param("since").format, Some(StringFormat::DateTime));
    assert_eq!(param("home").format, Some(StringFormat::Uri));
    assert_eq!(param("home").enum_values.as_ref().map(Vec::len), Some(2));
    assert!(param("ratio").const_value.is_some());
    assert_eq!(param("live").kind, ParamType::Boolean);
}

#[test]
fn space_plugins_says_why_the_settings_are_not_loaded() {
    let space = SpaceId("/work/p".to_owned());
    let state = |settings| {
        let plugins = plugins_of(space_plugins(
            None,
            &space,
            &SpaceListing {
                plugins: Vec::new(),
                settings,
            },
        ));
        (plugins.settings.state, plugins.settings.reason)
    };
    assert_eq!(state(SettingsView::Loading), (SettingsState::Loading, None));
    assert_eq!(state(SettingsView::Missing), (SettingsState::Missing, None));
    assert_eq!(
        state(SettingsView::Unusable("bad".to_owned())),
        (SettingsState::Unusable, Some("bad".to_owned()))
    );
}

fn crowded(count: usize) -> SpaceListing {
    let kind = listed_type();
    // One long description per plugin makes the list pass one frame at a few dozen plugins.
    let long = "d".repeat(40_000);
    let mut plugins = Vec::new();
    for n in 0..count {
        let mut plugin = listed_plugin(&format!("plug{n:03}"), vec![kind.clone()]);
        plugin.description = Some(long.clone());
        plugins.push(plugin);
    }
    listing(plugins)
}

#[test]
fn a_list_over_one_frame_keeps_the_longest_prefix_and_names_the_rest() {
    let space = SpaceId("/work/p".to_owned());
    let all = crowded(64);
    let plugins = plugins_of(space_plugins(Some(RequestId(3)), &space, &all));
    assert!(!plugins.plugins.is_empty() && plugins.plugins.len() < 64);
    assert_eq!(plugins.request, Some(RequestId(3)));
    let kept = plugins.plugins.len();
    assert_eq!(plugins.skipped.len(), 64 - kept);
    for (offset, skipped) in plugins.skipped.iter().enumerate() {
        assert_eq!(skipped.plugin, format!("plug{:03}@1", kept + offset));
        assert_eq!(skipped.reason, PLUGINS_TRIMMED_REASON);
    }
    let message = DaemonMessage::SpacePlugins(plugins.clone());
    assert!(message.encode().is_ok());
    // One more plugin would not have fitted.
    let mut more = plugins.clone();
    more.plugins.push(
        plugins_of(space_plugins(None, &space, &crowded(1)))
            .plugins
            .remove(0),
    );
    more.skipped.remove(0);
    assert!(DaemonMessage::SpacePlugins(more).encode().is_err());
}

#[test]
fn a_list_that_fits_has_nothing_skipped() {
    let space = SpaceId("/work/p".to_owned());
    let plugins = plugins_of(space_plugins(None, &space, &crowded(3)));
    assert_eq!(plugins.plugins.len(), 3);
    assert!(plugins.skipped.is_empty());
}

#[test]
fn a_message_that_cannot_be_framed_at_all_is_an_internal_error() {
    let space = SpaceId("/work/p".to_owned());
    let mut huge = listing(Vec::new());
    huge.settings = SettingsView::Unusable("x".repeat(1_100_000));
    match space_plugins(Some(RequestId(9)), &space, &huge) {
        DaemonMessage::Error(error) => {
            assert_eq!(error.code, ErrorCode::Internal);
            assert_eq!(error.message, PLUGINS_UNFRAMEABLE);
            assert_eq!(error.request, Some(RequestId(9)));
        }
        other => panic!("not an error: {other:?}"),
    }
}

#[test]
fn a_file_panel_is_listed_as_markdown_with_its_file() {
    let space = SpaceId("/work/app".to_owned());
    let mut shown = view(&space, "p", PanelState::Validated);
    shown.file.body = PanelBody::File(FollowedPath::parse("docs/plan.md").unwrap());
    let file = |problem: Option<&str>| {
        Some(Box::new(FollowedFile {
            path: "docs/plan.md".to_owned(),
            problem: problem.map(str::to_owned),
        }))
    };
    let entry = panel_summary(&shown, None);
    assert_eq!(
        (entry.renderer, entry.state, entry.error, entry.plugin),
        (Renderer::Markdown, PanelState::Validated, None, None)
    );
    assert_eq!(entry.file, file(None));

    shown.followed_problem = shown.error.clone();
    assert_eq!(panel_summary(&shown, None).file, file(Some("broken")));
    let reply = panel_part(RequestId(1), &shown, "# plan", None).unwrap();
    assert_eq!((reply.source.as_str(), reply.error), ("# plan", None));

    // Without a text the panel's own error says why.
    let mut failed = view(&space, "p", PanelState::Failed);
    failed.file.body = shown.file.body.clone();
    let entry = panel_summary(&failed, None);
    assert_eq!(entry.error.unwrap().code, "bad");
    assert_eq!(entry.file, file(None));
    assert_eq!(closed_summary(&failed).renderer, Renderer::Markdown);
    assert_eq!(
        panel_summary(&view(&space, "p", PanelState::Validated), None).file,
        None
    );
}

/// A file panel with `text`, read part by part, each checked to fit a frame.
fn parts(space: &SpaceId, id: &str, text: &str) -> Vec<Panel> {
    let mut view = view(space, id, PanelState::Validated);
    view.file.body = PanelBody::File(FollowedPath::parse("docs/plan.md").unwrap());
    let mut parts: Vec<Panel> = Vec::new();
    loop {
        let from = parts.last().map(|part| PanelPart {
            revision: view.revision,
            offset: part.next.unwrap(),
        });
        let part = panel_part(RequestId(u64::MAX), &view, text, from).unwrap();
        assert!(DaemonMessage::Panel(part.clone()).encode().is_ok());
        assert_ne!(part.next, Some(0));
        let last = part.next.is_none();
        parts.push(part);
        if last {
            return parts;
        }
    }
}

#[test]
fn a_file_panel_text_is_cut_into_parts_that_fit_a_frame() {
    let space = SpaceId("/work/app".to_owned());
    // Three-byte characters, so a cut by bytes alone would land inside one.
    let wide = "\u{20ac}".repeat(2_097_152 / 3);
    let plain = "a line of a plan with \"quotes\"\n".repeat(1_300_000 / 32);
    // The most a part can cost: every byte escapes to six.
    let controls = "\u{1}".repeat(2_097_152);
    for (text, expected) in [(&wide, 3), (&plain, 2), (&controls, 13)] {
        let parts = parts(&space, "p", text);
        assert_eq!(parts.len(), expected);
        let joined: String = parts.iter().map(|part| part.source.as_str()).collect();
        assert!(joined == *text);
    }
    assert_eq!(parts(&space, "p", "").len(), 1);
    // The longest names leave less room, and still some.
    let deep = SpaceId(format!("/{}", "\u{1}".repeat(4_095)));
    let joined: usize = parts(&deep, &worst_name(1), &controls)
        .iter()
        .map(|part| part.source.len())
        .sum();
    assert_eq!(joined, controls.len());
}

#[test]
fn a_part_is_refused_or_starts_over_by_its_revision() {
    let space = SpaceId("/work/app".to_owned());
    let mut shown = view(&space, "p", PanelState::Validated);
    shown.file.body = PanelBody::File(FollowedPath::parse("docs/plan.md").unwrap());
    let part = |revision, offset| {
        panel_part(
            RequestId(1),
            &shown,
            "a\u{20ac}b",
            Some(PanelPart { revision, offset }),
        )
        .map(|part| part.source)
    };
    assert_eq!(part(3, 1).as_deref(), Ok("\u{20ac}b"));
    assert_eq!(part(3, 5).as_deref(), Ok(""));
    assert_eq!(part(3, 2), Err(PART_REFUSED));
    assert_eq!(part(3, 6), Err(PART_REFUSED));
    assert_eq!(part(3, u32::MAX), Err(PART_REFUSED));
    for offset in [0, 2, 6] {
        assert_eq!(part(2, offset).as_deref(), Ok("a\u{20ac}b"));
    }
}

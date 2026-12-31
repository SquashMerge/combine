//! `panel.json`, `scratch.json` and the encoded size of a `panel` reply.

use combine_protocol::{
    CreatedBy, DaemonMessage, PageHosts, Panel, PanelError, PanelState, Renderer, RequestId,
    ResultDescriptor, ResultJson, WireMessage, MAX_FRAME_LEN,
};
use combined::core::{
    content_file, encode_scratch_meta, encode_view_panel, followed_path, panel_file_bound,
    panel_reply_len, parse_scratch_meta, parse_view_panel, PanelSkip, PANEL_MAX_BYTES,
    RECORDS_FILE,
};
use combined::model::{
    FollowedPath, PanelBody, PluginPanelFile, PluginRef, SpaceId, ViewPanelFile,
};

fn space() -> SpaceId {
    SpaceId("/work/app".to_owned())
}

#[test]
fn panel_reply_len_matches_the_encoded_frame() {
    let source = "graph TD\n  a --> b\n".repeat(50);
    let reply = DaemonMessage::Panel(Panel {
        request: RequestId(u64::MAX),
        space: space().0,
        id: "flow".to_owned(),
        revision: u64::MAX,
        renderer: Renderer::Mermaid,
        source: source.clone(),
        state: PanelState::ValidatedParserOnly,
        error: Some(PanelError {
            code: "unsupported_diagram".to_owned(),
            message: "\u{1}".repeat(1024),
            line: Some(u32::MAX),
            column: Some(u32::MAX),
            snippet: Some("\u{1}".repeat(1024)),
        }),
        descriptor: None,
        result: None,
        next: None,
    });
    let frame = reply.encode().unwrap();
    assert_eq!(
        panel_reply_len(&space(), "flow", Renderer::Mermaid, &source),
        frame.len() - 4
    );
}

#[test]
fn a_records_panels_reply_is_measured_with_its_descriptor_and_raw_result() {
    let result = format!(
        r#"{{"type":"combine/log@1","records":[{}]}}"#,
        r#"{"text":"line"},"#.repeat(40) + r#"{"text":"end"}"#
    );
    let file = format!(
        r#"{{"descriptor":{{"record_type":"combine/log@1","columns":null,"x_axis":null}},"result":{result}}}"#
    );
    let reply = DaemonMessage::Panel(Panel {
        request: RequestId(u64::MAX),
        space: space().0,
        id: "log".to_owned(),
        revision: u64::MAX,
        renderer: Renderer::Records,
        source: String::new(),
        state: PanelState::ValidatedParserOnly,
        error: Some(PanelError {
            code: "unsupported_diagram".to_owned(),
            message: "\u{1}".repeat(1024),
            line: Some(u32::MAX),
            column: Some(u32::MAX),
            snippet: Some("\u{1}".repeat(1024)),
        }),
        descriptor: Some(Box::new(ResultDescriptor {
            record_type: "combine/log@1".to_owned(),
            columns: None,
            x_axis: None,
            y_axis: None,
        })),
        result: Some(Box::new(ResultJson::new(result).unwrap())),
        next: None,
    });
    let frame = reply.encode().unwrap();
    assert_eq!(
        panel_reply_len(&space(), "log", Renderer::Records, &file),
        frame.len() - 4
    );
    let unreadable = panel_reply_len(&space(), "log", Renderer::Records, "");
    assert!(unreadable < frame.len() - 4);
}

#[test]
fn the_records_file_is_records_json_and_the_renderer_parses() {
    assert_eq!(content_file(Renderer::Records), Some(RECORDS_FILE));
    assert_eq!(RECORDS_FILE, "records.json");
    assert_eq!(panel_file_bound(RECORDS_FILE), 1_048_576);
    assert_eq!(
        parse(r#"{"version":1,"renderer":"records"}"#).unwrap().body,
        PanelBody::Static(Renderer::Records)
    );
}

#[test]
fn a_204800_byte_control_source_does_not_fit_and_a_plain_one_does() {
    let controls = "\u{1}".repeat(204_800);
    assert!(panel_reply_len(&space(), "p", Renderer::Markdown, &controls) > MAX_FRAME_LEN as usize);
    let plain = "a".repeat(204_800);
    assert!(panel_reply_len(&space(), "p", Renderer::Markdown, &plain) <= MAX_FRAME_LEN as usize);
}

#[test]
fn the_largest_view_panel_file_encodes_within_8192() {
    let file = ViewPanelFile {
        body: PanelBody::Static(Renderer::Markdown),
        title: Some("\"".repeat(1024)),
        idempotency_key: Some("\"".repeat(256)),
        created_by: Some(CreatedBy::Agent {
            slot: Some("\"".repeat(256)),
        }),
        placement: Some("\"".repeat(256)),
    };
    let bytes = encode_view_panel(&file);
    // 163 bytes of fixed text plus 3,584 of fully escaped fields; far below the 8,192 bound.
    assert_eq!(bytes.len(), 3_747);
    assert!(bytes.len() <= PANEL_MAX_BYTES as usize);
    assert_eq!(parse_view_panel("p", &bytes), Ok(file));
}

#[test]
fn the_largest_file_panel_encodes_within_8192() {
    let file = ViewPanelFile {
        body: PanelBody::File(FollowedPath::parse(&format!("{}.md", "\"".repeat(1_021))).unwrap()),
        title: Some("\"".repeat(1024)),
        idempotency_key: Some("\"".repeat(256)),
        created_by: Some(CreatedBy::Agent {
            slot: Some("\"".repeat(256)),
        }),
        placement: Some("\"".repeat(256)),
    };
    let bytes = encode_view_panel(&file);
    assert_eq!(bytes.len(), 5_806);
    assert!(bytes.len() <= PANEL_MAX_BYTES as usize);
    assert_eq!(parse_view_panel("p", &bytes), Ok(file));
}

#[test]
fn a_file_goes_only_with_the_markdown_renderer() {
    let refused = |json: &str| parse(json).unwrap_err().reason();
    let body = parse(r#"{"version":1,"renderer":"markdown","file":"docs/plan.md"}"#)
        .unwrap()
        .body;
    assert_eq!(
        body,
        PanelBody::File(FollowedPath::parse("docs/plan.md").unwrap())
    );
    for renderer in ["mermaid", "records"] {
        assert_eq!(
            refused(&format!(
                r#"{{"version":1,"renderer":"{renderer}","file":"a.md"}}"#
            )),
            "only a markdown panel can name a file"
        );
    }
    assert_eq!(
        refused(r#"{"version":1,"plugin":"gh@1/issues","file":"a.md"}"#),
        "panel.json has both file and plugin; a panel is one or the other"
    );
    assert_eq!(
        refused(r#"{"version":1,"renderer":"markdown","file":"../a.md"}"#),
        "file: the path leads outside the project"
    );
    assert!(refused(r#"{"version":1,"renderer":"markdown","file":7}"#).contains("must be a string"));
}

#[test]
fn a_web_panel_names_its_sites() {
    let hosts = |json: &str| parse(json).map(|file| file.body);
    let none = Ok(PanelBody::Web(PageHosts::default()));
    assert_eq!(hosts(r#"{"version":1,"renderer":"web"}"#), none);
    assert_eq!(hosts(r#"{"version":1,"renderer":"web","hosts":[]}"#), none);
    assert_eq!(
        hosts(r#"{"version":1,"renderer":"web","hosts":["*"]}"#),
        Ok(PanelBody::Web(PageHosts::Any))
    );
    let names = r#"{"version":1,"renderer":"web","hosts":["b.example","a.example"]}"#;
    let two = PageHosts::parse(&["a.example", "b.example"]).unwrap();
    assert_eq!(hosts(names), Ok(PanelBody::Web(two)));
    let file = parse(names).unwrap();
    assert_eq!(parse_view_panel("p", &encode_view_panel(&file)), Ok(file));

    let refused = |json: &str| parse(json).unwrap_err().reason();
    for bad in [
        r#""a.example""#,
        "[7]",
        r#"["localhost"]"#,
        r#"["*","a.example"]"#,
        r#"["127.0.0.1"]"#,
    ] {
        let why = refused(&format!(
            r#"{{"version":1,"renderer":"web","hosts":{bad}}}"#
        ));
        assert!(why.starts_with("hosts"), "{bad}: {why}");
    }
    let elsewhere = refused(r#"{"version":1,"renderer":"markdown","hosts":[]}"#);
    assert!(
        elsewhere.contains("goes only with a web panel"),
        "{elsewhere}"
    );
    assert_eq!(
        refused(r#"{"version":1,"renderer":"web","file":"a.md"}"#),
        "only a markdown panel can name a file"
    );
}

#[test]
fn a_typed_path_becomes_one_in_the_project() {
    let root = "/work/app";
    for (input, stored) in [
        ("docs/plan.md", "docs/plan.md"),
        ("./docs/plan.md", "docs/plan.md"),
        ("/work/app/docs/plan.md", "docs/plan.md"),
    ] {
        assert_eq!(followed_path(root, input).unwrap().as_str(), stored);
    }
    assert_eq!(followed_path("/", "/a.md").unwrap().as_str(), "a.md");
    for (input, why) in [
        ("/work/apple/plan.md", "the path leads outside the project"),
        ("/work/app", "the path leads outside the project"),
        ("../plan.md", "the path leads outside the project"),
        ("/work/app/.git/x.md", "the path leads into .git"),
        ("main.rs", "only .md and .markdown files can be shown"),
    ] {
        assert_eq!(followed_path(root, input).unwrap_err().to_string(), why);
    }
}

#[test]
fn encode_writes_the_fields_in_order_with_a_trailing_newline() {
    let file = ViewPanelFile {
        body: PanelBody::Static(Renderer::Mermaid),
        title: Some("Flow".to_owned()),
        idempotency_key: None,
        created_by: Some(CreatedBy::User),
        placement: Some("main".to_owned()),
    };
    let text = String::from_utf8(encode_view_panel(&file)).unwrap();
    assert!(text.ends_with("}\n"));
    let version = text.find("\"version\"").unwrap();
    let renderer = text.find("\"renderer\"").unwrap();
    let title = text.find("\"title\"").unwrap();
    let created_by = text.find("\"created_by\"").unwrap();
    let placement = text.find("\"placement\"").unwrap();
    assert!(version < renderer && renderer < title && title < created_by && created_by < placement);
    assert!(!text.contains("idempotency_key"));
    assert!(!text.contains("\"id\""));
}

#[test]
fn placement_round_trips_and_a_file_without_it_parses() {
    let file = ViewPanelFile {
        body: PanelBody::Static(Renderer::Markdown),
        title: None,
        idempotency_key: None,
        created_by: None,
        placement: Some("main".to_owned()),
    };
    let bytes = encode_view_panel(&file);
    assert!(String::from_utf8(bytes.clone())
        .unwrap()
        .contains("\"placement\": \"main\""));
    assert_eq!(parse_view_panel("p", &bytes), Ok(file));
    let bare = parse(r#"{"version":1,"renderer":"markdown"}"#).unwrap();
    assert_eq!(bare.placement, None);
    assert!(!String::from_utf8(encode_view_panel(&bare))
        .unwrap()
        .contains("placement"));
    assert!(parse(r#"{"version":1,"renderer":"markdown","placement":""}"#).is_err());
}

fn parse(json: &str) -> Result<ViewPanelFile, PanelSkip> {
    parse_view_panel("p", json.as_bytes())
}

#[test]
fn view_panel_parse_checks_run_in_order_with_their_texts() {
    assert!(matches!(parse("{"), Err(PanelSkip::BadJson(_))));
    assert_eq!(parse("[]"), Err(PanelSkip::NotObject));
    assert_eq!(parse(r#"{"version":9}"#), Err(PanelSkip::NotView));
    assert_eq!(
        parse(r#"{"renderer":"markdown"}"#),
        Err(PanelSkip::NoVersion)
    );
    assert_eq!(
        parse(r#"{"version":2,"renderer":"markdown"}"#)
            .unwrap_err()
            .to_string(),
        "unsupported version 2; this daemon reads version 1"
    );
    assert_eq!(
        parse(r#"{"version":1,"id":"q","renderer":"nope"}"#),
        Err(PanelSkip::IdMismatch)
    );
    assert_eq!(
        parse(r#"{"version":1,"renderer":"nope"}"#)
            .unwrap_err()
            .to_string(),
        "renderer must be \"mermaid\", \"markdown\", \"records\" or \"web\""
    );
    assert_eq!(
        parse(r#"{"version":1,"renderer":"markdown","title":""}"#)
            .unwrap_err()
            .to_string(),
        "title must be a string of 1 to 1024 bytes with no control characters"
    );
    assert_eq!(
        parse(r#"{"version":1,"renderer":"markdown","idempotency_key":"a\nb"}"#)
            .unwrap_err()
            .to_string(),
        "idempotency_key must be a string of 1 to 256 bytes with no control characters"
    );
    assert_eq!(
        parse(r#"{"version":1,"renderer":"markdown","created_by":{"type":"robot"}}"#)
            .unwrap_err()
            .to_string(),
        "created_by must be {\"type\":\"user\"} or {\"type\":\"agent\",\"slot\":<slot or null>}"
    );
    assert_eq!(
        parse(r#"{"version":1,"renderer":"markdown","created_by":{"type":"agent","slot":""}}"#)
            .unwrap_err()
            .to_string(),
        "created_by.slot must be 1 to 256 bytes with no control characters"
    );
    assert_eq!(
        parse(r#"{"version":1,"renderer":"markdown","placement":"a\nb"}"#)
            .unwrap_err()
            .to_string(),
        "placement must be a tile ID of 1 to 256 bytes with no control characters"
    );
    let file = parse(
        r#"{"version":1,"id":"p","renderer":"markdown","extra":true,
            "created_by":{"type":"agent","slot":null},"placement":"main"}"#,
    )
    .unwrap();
    assert_eq!(file.created_by, Some(CreatedBy::Agent { slot: None }));
    assert_eq!(file.placement.as_deref(), Some("main"));
}

#[test]
fn a_terminal_template_with_a_bad_version_is_not_a_view_panel() {
    assert_eq!(
        parse(r#"{"version":7,"content":{"type":"terminal"}}"#),
        Err(PanelSkip::NotView)
    );
}

#[test]
fn scratch_meta_round_trips_and_refuses_with_its_reasons() {
    let key = space().sha256_hex();
    let bytes = encode_scratch_meta(&space(), 1_700_000_000_000);
    assert!(bytes.ends_with(b"\n"));
    let meta = parse_scratch_meta(&key, &bytes).unwrap();
    assert_eq!(meta.space, space());
    assert_eq!(meta.changed_at_ms, 1_700_000_000_000);

    let err = |json: &str| parse_scratch_meta(&key, json.as_bytes()).unwrap_err();
    assert!(err("{").starts_with("scratch.json isn't valid JSON: "));
    assert_eq!(err("[]"), "scratch.json isn't a JSON object");
    assert_eq!(err("{}"), "scratch.json has no version");
    assert_eq!(
        err(r#"{"version":3}"#),
        "unsupported version 3; this daemon reads version 1"
    );
    assert_eq!(
        err(r#"{"version":1,"space":"rel","changed_at_ms":1}"#),
        "space must be an absolute folder path"
    );
    assert_eq!(
        err(r#"{"version":1,"space":"/a","changed_at_ms":"x"}"#),
        "changed_at_ms must be an integer"
    );
    assert_eq!(
        err(r#"{"version":1,"space":"/a","changed_at_ms":1}"#),
        "scratch.json names another space"
    );
}

#[test]
fn files_and_bounds() {
    assert_eq!(content_file(Renderer::Mermaid), Some("diagram.mmd"));
    assert_eq!(content_file(Renderer::Markdown), Some("content.md"));
    assert_eq!(panel_file_bound("panel.json"), 8_192);
    assert_eq!(panel_file_bound("scratch.json"), 8_192);
    assert_eq!(panel_file_bound("content.md"), 1_048_576);
}

fn plugin_file(params: &[(&str, serde_json::Value)]) -> ViewPanelFile {
    ViewPanelFile {
        body: PanelBody::Plugin(PluginPanelFile {
            reference: PluginRef::parse("jira@1/issue-list").unwrap(),
            params: params
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect(),
        }),
        title: Some("Issues".to_owned()),
        idempotency_key: Some("k".to_owned()),
        created_by: Some(CreatedBy::User),
        placement: Some("main".to_owned()),
    }
}

#[test]
fn a_plugin_panel_file_round_trips_with_plugin_where_renderer_was() {
    let file = plugin_file(&[
        ("project", serde_json::json!("PROJ")),
        ("limit", serde_json::json!(25)),
        ("open", serde_json::json!(true)),
    ]);
    let bytes = encode_view_panel(&file);
    let text = String::from_utf8(bytes.clone()).unwrap();
    assert!(text.ends_with("}\n"));
    assert!(!text.contains("renderer"));
    let at = |key: &str| text.find(&format!("\"{key}\"")).unwrap();
    assert!(
        at("version") < at("plugin")
            && at("plugin") < at("params")
            && at("params") < at("title")
            && at("title") < at("idempotency_key")
            && at("idempotency_key") < at("created_by")
            && at("created_by") < at("placement")
    );
    assert!(text.contains("\"plugin\": \"jira@1/issue-list\""));
    assert!(bytes.len() <= PANEL_MAX_BYTES as usize);
    assert_eq!(parse_view_panel("p", &bytes), Ok(file.clone()));
    assert_eq!(file.body.renderer(), None);
}

#[test]
fn empty_params_are_not_written() {
    let file = plugin_file(&[]);
    let text = String::from_utf8(encode_view_panel(&file)).unwrap();
    assert!(!text.contains("params"));
    assert_eq!(parse_view_panel("p", text.as_bytes()), Ok(file));
    let parsed = parse(r#"{"version":1,"plugin":"a@2/b-c","params":{}}"#).unwrap();
    assert_eq!(
        parsed.body,
        PanelBody::Plugin(PluginPanelFile {
            reference: PluginRef::parse("a@2/b-c").unwrap(),
            params: Default::default(),
        })
    );
}

#[test]
fn the_plugin_checks_run_in_order_with_their_texts() {
    let reason = |json: &str| parse(json).unwrap_err().to_string();
    assert_eq!(
        parse(r#"{"version":1,"params":{}}"#),
        Err(PanelSkip::NotView)
    );
    assert_eq!(
        parse(r#"{"plugin":"a@1/b"}"#),
        Err(PanelSkip::NoVersion),
        "the version is checked before the plugin"
    );
    assert_eq!(
        parse(r#"{"version":1,"id":"q","plugin":"nope"}"#),
        Err(PanelSkip::IdMismatch),
        "the id is checked before the plugin"
    );
    assert_eq!(
        reason(r#"{"version":1,"renderer":"markdown","plugin":"nope"}"#),
        "panel.json has both renderer and plugin; a panel is one or the other"
    );
    for plugin in ["nope", "a@x/b", "A@1/b", "a@1/", "a@1", "7"] {
        assert_eq!(
            reason(&format!(r#"{{"version":1,"plugin":"{plugin}"}}"#)),
            "plugin must be <plugin>@<major>/<panel type>",
            "{plugin}"
        );
    }
    assert_eq!(
        reason(r#"{"version":1,"plugin":7}"#),
        "plugin must be <plugin>@<major>/<panel type>"
    );
    assert_eq!(
        reason(r#"{"version":1,"renderer":"markdown","params":{}}"#),
        "params goes only with plugin"
    );
    assert_eq!(
        reason(r#"{"version":1,"plugin":"a@1/b","params":[]}"#),
        "params must be an object"
    );
    let many: Vec<String> = (0..33).map(|n| format!("\"p{n}\":1")).collect();
    assert_eq!(
        reason(&format!(
            r#"{{"version":1,"plugin":"a@1/b","params":{{{}}}}}"#,
            many.join(",")
        )),
        "params holds 33 values; the limit is 32"
    );
    for name in ["Project", "1a", "a-b", "", &"a".repeat(65)] {
        assert_eq!(
            reason(&format!(
                r#"{{"version":1,"plugin":"a@1/b","params":{{"{name}":1}}}}"#
            )),
            "params has a name that isn't 1 to 64 bytes of a-z, 0-9 and _, starting with a letter",
            "{name:?}"
        );
    }
    for value in ["null", "[1]", r#"{"a":1}"#] {
        assert_eq!(
            reason(&format!(
                r#"{{"version":1,"plugin":"a@1/b","params":{{"limit":{value}}}}}"#
            )),
            "params.limit must be a string, number or boolean",
            "{value}"
        );
    }
    assert_eq!(
        reason(r#"{"version":1,"plugin":"a@1/b","title":""}"#),
        format!(
            "title {}",
            "must be a string of 1 to 1024 bytes with no control characters"
        )
    );
}

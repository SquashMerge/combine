//! `emit_event` and `list_event_topics` over a scripted panel API and a recording audit: the
//! arguments, the refusals and their fixed messages, the channel bucket, the audit line, the
//! stamps and the 768 KiB cap on the topic list.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use combine_protocol::TermId;
use combined::core::{
    topic_list, CallerMatch, EmitRefusal, EventLimits, ListenedTopic, Listeners, PanelApiError,
    ResolvedCaller, TopicList, BUILT_IN_TOPICS, BUILT_IN_TYPES,
};
use combined::mcp_server::{McpAudit, McpOptions, McpServer, PanelApi};
use combined::model::{EventCursor, SpaceId};
use serde_json::Value;

const SPACE: &str = "/work";
const CAP: usize = 786_432;

type EmitAnswer = Result<Result<EventCursor, EmitRefusal>, PanelApiError>;

/// A panel API that answers `emit` from a script and lists its own synthetic topics.
struct EventsApi {
    emit: Mutex<EmitAnswer>,
    emits: Mutex<Vec<(String, String, Option<TermId>)>>,
    listened: Vec<ListenedTopic>,
}

impl EventsApi {
    fn new() -> EventsApi {
        EventsApi::answering(Ok(Ok(EventCursor { epoch: 9, seq: 1 })))
    }

    fn answering(answer: EmitAnswer) -> EventsApi {
        EventsApi {
            emit: Mutex::new(answer),
            emits: Mutex::new(Vec::new()),
            listened: Vec::new(),
        }
    }

    fn listening(listened: Vec<ListenedTopic>) -> EventsApi {
        EventsApi {
            listened,
            ..EventsApi::new()
        }
    }

    fn emits(&self) -> Vec<(String, String, Option<TermId>)> {
        self.emits.lock().unwrap().clone()
    }
}

impl PanelApi for EventsApi {
    fn create(
        &self,
        _: combined::core::PanelCreate,
    ) -> Result<combined::core::PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn update(
        &self,
        _: &str,
        _: combined::core::PanelUpdate,
    ) -> Result<combined::core::PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn remove(&self, _: &str) -> Result<combined::core::PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn status(&self, _: &str) -> Result<combined::core::PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn list(&self) -> Result<combined::core::PanelList, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn render_status(&self, _: &str) -> Result<Vec<combined::core::ClientRender>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }

    fn emit(
        &self,
        topic: &str,
        payload: &str,
        terminal: Option<&TermId>,
    ) -> Result<Result<EventCursor, EmitRefusal>, PanelApiError> {
        self.emits
            .lock()
            .unwrap()
            .push((topic.to_owned(), payload.to_owned(), terminal.cloned()));
        self.emit.lock().unwrap().clone()
    }

    fn list_topics(&self) -> Result<TopicList, PanelApiError> {
        Ok(topic_list(&SpaceId(SPACE.to_owned()), &self.listened))
    }
}

#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

impl McpAudit for Recorder {
    fn record(&self, line: &str) {
        self.0.lock().unwrap().push(line.to_owned());
    }
}

impl Recorder {
    fn lines(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

fn caller(terminal: Option<&str>) -> ResolvedCaller {
    ResolvedCaller {
        space: SpaceId(SPACE.to_owned()),
        slot: None,
        by: CallerMatch::Terminal,
        terminal: terminal.map(|term| TermId(format!("fake:{term}"))),
    }
}

fn server_with(terminal: Option<&str>, events: EventLimits) -> (McpServer, Arc<Recorder>) {
    let audit = Arc::new(Recorder::default());
    let options = McpOptions {
        wait: std::time::Duration::from_millis(50),
        poll: std::time::Duration::from_millis(5),
    };
    let server = McpServer::new(caller(terminal), options, audit.clone()).with_events(events);
    (server, audit)
}

fn server() -> (McpServer, Arc<Recorder>) {
    server_with(Some("t1"), EventLimits::default())
}

fn request(id: u64, method: &str, params: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#)
}

fn call_text(server: &McpServer, api: &EventsApi, name: &str, arguments: &str) -> String {
    let closed = AtomicBool::new(false);
    let message = request(
        1,
        "tools/call",
        &format!(r#"{{"name":"{name}","arguments":{arguments}}}"#),
    );
    server
        .handle(&message, api, &closed)
        .expect("a reply")
        .as_str()
        .to_owned()
}

/// A tool call's parsed result text and its isError flag.
fn tool(server: &McpServer, api: &EventsApi, name: &str, arguments: &str) -> (Value, bool) {
    let reply: Value = serde_json::from_str(&call_text(server, api, name, arguments)).unwrap();
    let result = &reply["result"];
    let text = result["content"][0]["text"].as_str().expect("text content");
    (
        serde_json::from_str(text).unwrap(),
        result["isError"].as_bool().unwrap(),
    )
}

fn emit(server: &McpServer, api: &EventsApi, topic: &str, payload: &str) -> (Value, bool) {
    let topic = serde_json::to_string(topic).unwrap();
    tool(
        server,
        api,
        "emit_event",
        &format!(r#"{{"topic":{topic},"payload":{payload}}}"#),
    )
}

fn code(result: &(Value, bool)) -> &str {
    assert!(result.1, "not an error: {}", result.0);
    result.0["error"]["code"].as_str().unwrap()
}

fn message(result: &(Value, bool)) -> &str {
    result.0["error"]["message"].as_str().unwrap()
}

/// A JSON object of exactly `len` bytes.
fn object(len: usize) -> String {
    let text = format!("{{\"k\":\"{}\"}}", "x".repeat(len - 8));
    assert_eq!(text.len(), len);
    text
}

#[test]
fn the_event_tool_descriptions_state_their_limits_and_that_payloads_are_untrusted() {
    let (server, _) = server();
    let closed = AtomicBool::new(false);
    let reply = server
        .handle(&request(1, "tools/list", "{}"), &EventsApi::new(), &closed)
        .unwrap();
    let reply: Value = serde_json::from_str(reply.as_str()).unwrap();
    let tools = reply["result"]["tools"].as_array().unwrap();
    let description = |name: &str| -> String {
        let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
        tool["description"].as_str().unwrap().to_owned()
    };
    let emit = description("emit_event");
    for needle in [
        "16,384",
        "10 emit_event calls a second",
        "untrusted data",
        "forbidden_topic",
        "payload_too_large",
    ] {
        assert!(emit.contains(needle), "{needle}");
    }
    let list = description("list_event_topics");
    for needle in ["768 KiB", "untrusted data", "truncated"] {
        assert!(list.contains(needle), "{needle}");
    }
}

#[test]
fn emit_event_answers_its_space_and_cursor() {
    let (server, _) = server();
    let api = EventsApi::answering(Ok(Ok(EventCursor { epoch: 42, seq: 7 })));
    let answered = emit(&server, &api, "agent/handoff", r#"{ "to" : "review" }"#);
    assert!(!answered.1, "{}", answered.0);
    assert_eq!(answered.0["space"], SPACE);
    assert_eq!(answered.0["cursor"]["epoch"], 42);
    assert_eq!(answered.0["cursor"]["seq"], 7);
    let emits = api.emits();
    assert_eq!(emits.len(), 1);
    assert_eq!(emits[0].0, "agent/handoff");
    assert_eq!(emits[0].1, r#"{ "to" : "review" }"#);
    assert_eq!(emits[0].2, Some(TermId("fake:t1".to_owned())));
}

#[test]
fn a_cwd_caller_emits_with_no_terminal() {
    let (server, _) = server_with(None, EventLimits::default());
    let api = EventsApi::new();
    assert!(!emit(&server, &api, "agent/x", "{}").1);
    assert_eq!(api.emits()[0].2, None);
}

#[test]
fn emit_refusals_map_to_their_codes() {
    let (server, _) = server();
    let big = object(16_385);
    let cases: [(&str, &str, &str, &str); 7] = [
        (
            "agent.status",
            "{}",
            "forbidden_topic",
            "agent, terminal, panel, layout and space topics are built in: only the daemon emits them",
        ),
        (
            "plugin/p/x",
            "{}",
            "unknown_topic",
            "an agent emits agent/<name> topics; plugin topics come with milestone M4",
        ),
        (
            "agent/",
            "{}",
            "invalid_arguments",
            "a topic is agent/<name>, where <name> is 1 to 64 bytes of a-z, 0-9, _, . and -",
        ),
        (
            "agent/x",
            &big,
            "payload_too_large",
            "the payload is 16385 bytes of JSON text; the limit is 16384",
        ),
        (
            "agent/x",
            "[1]",
            "invalid_payload",
            "the payload must be a JSON object",
        ),
        (
            "agent/x",
            r#""text""#,
            "invalid_payload",
            "the payload must be a JSON object",
        ),
        (
            "agent.status",
            &big,
            "payload_too_large",
            "the payload is 16385 bytes of JSON text; the limit is 16384",
        ),
    ];
    let api = EventsApi::new();
    for (topic, payload, want_code, want_message) in cases {
        let refused = emit(&server, &api, topic, payload);
        assert_eq!(code(&refused), want_code, "{topic}");
        assert_eq!(message(&refused), want_message, "{topic}");
    }
    assert!(api.emits().is_empty(), "a refused emit reached the bus");
    let at_the_cap = emit(&server, &api, "agent/x", &object(16_384));
    assert!(!at_the_cap.1, "{}", at_the_cap.0);
}

#[test]
fn emit_argument_refusals_are_invalid_arguments() {
    let (server, _) = server();
    let api = EventsApi::new();
    let fixed = "emit_event takes {topic, payload}: topic a string and payload a JSON object, and no other field";
    for arguments in [
        r#"{"topic":"agent/x","payload":{},"extra":1}"#,
        r#"{"topic":5,"payload":{}}"#,
    ] {
        let refused = tool(&server, &api, "emit_event", arguments);
        assert_eq!(code(&refused), "invalid_arguments", "{arguments}");
        assert_eq!(message(&refused), fixed);
    }
    let no_topic = tool(&server, &api, "emit_event", r#"{"payload":{}}"#);
    assert_eq!(message(&no_topic), "topic is required");
    let no_payload = tool(&server, &api, "emit_event", r#"{"topic":"agent/x"}"#);
    assert_eq!(code(&no_payload), "invalid_arguments");
    assert_eq!(message(&no_payload), "payload is required");
    let not_an_object = tool(&server, &api, "emit_event", "[]");
    assert_eq!(message(&not_an_object), "arguments must be an object");
    assert!(api.emits().is_empty());
}

#[test]
fn the_space_bucket_and_api_failures_map_to_their_codes() {
    let (server, _) = server();
    let limited = EventsApi::answering(Ok(Err(EmitRefusal::RateLimited)));
    let refused = emit(&server, &limited, "agent/x", "{}");
    assert_eq!(code(&refused), "rate_limited");
    assert_eq!(
        message(&refused),
        "the space's events went past 200 a second (burst 400); try again later"
    );
    let stopped = EventsApi::answering(Err(PanelApiError::Stopped));
    assert_eq!(code(&emit(&server, &stopped, "agent/x", "{}")), "stopped");
}

#[test]
fn no_error_message_echoes_the_payload() {
    let (server, _) = server();
    let api = EventsApi::new();
    let secret = r#"{"SECRET-KEY":"SECRET-PAYLOAD"}"#;
    let long = format!(r#"{{"SECRET-KEY":"{}"}}"#, "SECRET-PAYLOAD".repeat(1_200));
    for (topic, payload) in [
        ("agent.SECRET-TOPIC", secret),
        ("plugin/SECRET-TOPIC/x", secret),
        ("agent/SECRET TOPIC", secret),
        ("agent/x", r#""SECRET-PAYLOAD""#),
        ("agent/x", "[\"SECRET-PAYLOAD\"]"),
        ("agent/SECRET-TOPIC", long.as_str()),
    ] {
        let refused = emit(&server, &api, topic, payload);
        assert!(refused.1, "{topic}");
        assert!(
            !refused.0.to_string().contains("SECRET"),
            "{topic}: {}",
            refused.0
        );
    }
    for arguments in [
        r#"{"topic":"agent/x","payload":{},"SECRET-FIELD":"SECRET-VALUE"}"#,
        r#"{"topic":"agent/x","payload":{"a":1},"payload":{"SECRET-DUPLICATE":1}}"#,
    ] {
        let refused = tool(&server, &api, "emit_event", arguments);
        assert!(refused.1, "{arguments}");
        assert!(!refused.0.to_string().contains("SECRET"), "{}", refused.0);
    }
}

#[test]
fn the_channel_bucket_refuses_past_its_burst() {
    let limits = EventLimits {
        emit_per_sec: 0,
        emit_burst: 2,
        ..EventLimits::default()
    };
    let (server, audit) = server_with(Some("t1"), limits);
    let api = EventsApi::new();
    assert!(!emit(&server, &api, "agent/x", "{}").1);
    assert!(!emit(&server, &api, "agent/x", "{}").1);
    let refused = emit(&server, &api, "agent/x", "{}");
    assert_eq!(code(&refused), "rate_limited");
    assert_eq!(
        message(&refused),
        "more than 0 emit_event calls a second (burst 2) on this connection; try again later"
    );
    assert_eq!(api.emits().len(), 2, "the third call reached the loop");
    assert_eq!(
        audit.lines().last().unwrap(),
        r#"mcp emit_event space="/work" slot=null topic="agent/x" error=rate_limited"#
    );
}

#[test]
fn a_refusal_by_check_spends_no_channel_token() {
    let limits = EventLimits {
        emit_per_sec: 0,
        emit_burst: 1,
        ..EventLimits::default()
    };
    let (server, _) = server_with(Some("t1"), limits);
    let api = EventsApi::new();
    assert_eq!(
        code(&emit(&server, &api, "agent.status", "{}")),
        "forbidden_topic"
    );
    assert!(!emit(&server, &api, "agent/x", "{}").1);
}

#[test]
fn the_emit_audit_line_never_holds_the_payload() {
    let (server, audit) = server();
    let api = EventsApi::answering(Ok(Ok(EventCursor { epoch: 3, seq: 12 })));
    let secret = r#"{"k":"SECRET-PAYLOAD"}"#;
    emit(&server, &api, "agent/a", secret);
    *api.emit.lock().unwrap() = Ok(Err(EmitRefusal::RateLimited));
    emit(&server, &api, "agent/b", secret);
    emit(&server, &api, "agent.status", secret);
    emit(&server, &api, "plugin/p/x", secret);
    emit(&server, &api, "agent/c", r#"["SECRET-PAYLOAD"]"#);
    emit(&server, &api, "agent/d", &object(16_385));
    let long = format!("agent/{}", "a".repeat(294));
    emit(&server, &api, &long, secret);
    let accented = format!("agent/{}", "\u{e9}".repeat(100));
    emit(&server, &api, &accented, secret);
    tool(&server, &api, "emit_event", r#"{"payload":{}}"#);
    tool(&server, &api, "emit_event", r#"{"topic":"agent/x"}"#);
    tool(&server, &api, "emit_event", r#"{"topic":5,"payload":{}}"#);
    tool(&server, &api, "list_event_topics", "{}");
    let kept_accent = "\u{e9}".repeat(61);
    let expected = [
        r#"mcp emit_event space="/work" slot=null topic="agent/a" seq=12"#.to_owned(),
        r#"mcp emit_event space="/work" slot=null topic="agent/b" error=rate_limited"#.to_owned(),
        r#"mcp emit_event space="/work" slot=null topic="agent.status" error=forbidden_topic"#
            .to_owned(),
        r#"mcp emit_event space="/work" slot=null topic="plugin/p/x" error=unknown_topic"#
            .to_owned(),
        r#"mcp emit_event space="/work" slot=null topic="agent/c" error=invalid_payload"#
            .to_owned(),
        r#"mcp emit_event space="/work" slot=null topic="agent/d" error=payload_too_large"#
            .to_owned(),
        format!(
            r#"mcp emit_event space="/work" slot=null topic="{}" error=invalid_arguments"#,
            &long[..128]
        ),
        format!(
            r#"mcp emit_event space="/work" slot=null topic="agent/{kept_accent}" error=invalid_arguments"#
        ),
        r#"mcp emit_event space="/work" slot=null topic=null error=invalid_arguments"#.to_owned(),
        r#"mcp emit_event space="/work" slot=null topic="agent/x" error=invalid_arguments"#
            .to_owned(),
        r#"mcp emit_event space="/work" slot=null topic=null error=invalid_arguments"#.to_owned(),
    ];
    assert_eq!(
        audit.lines(),
        expected,
        "list_event_topics wrote a line, or a line differs"
    );
    for line in audit.lines() {
        assert!(!line.contains("SECRET"), "{line}");
    }
}

#[test]
fn stamps_come_from_the_daemon_never_the_arguments() {
    let (server, _) = server();
    let api = EventsApi::new();
    let extra = tool(
        &server,
        &api,
        "emit_event",
        r#"{"topic":"agent/x","payload":{},"source":{"type":"daemon"}}"#,
    );
    assert_eq!(code(&extra), "invalid_arguments");
    assert!(api.emits().is_empty());
    let forged = r#"{"source":{"type":"daemon"},"provenance":"backend","cause":{"x":1}}"#;
    let answered = emit(&server, &api, "agent/x", forged);
    assert!(!answered.1, "{}", answered.0);
    let emits = api.emits();
    assert_eq!(emits.len(), 1);
    assert_eq!(emits[0].1, forged, "the payload is kept as sent");
    assert_eq!(
        emits[0].2,
        Some(TermId("fake:t1".to_owned())),
        "the source comes from the resolved caller"
    );
    let reserved = emit(&server, &api, "agent.status", "{}");
    assert_eq!(code(&reserved), "forbidden_topic");
}

fn names(list: &Value) -> Vec<&str> {
    list["topics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|topic| topic["topic"].as_str().unwrap())
        .collect()
}

#[test]
fn list_event_topics_answers_space_topics_and_truncated() {
    let (server, audit) = server();
    let (list, is_error) = tool(&server, &EventsApi::new(), "list_event_topics", "{}");
    assert!(!is_error, "{list}");
    assert_eq!(list["space"], SPACE);
    assert_eq!(list["truncated"], false);
    assert!(list.get("types").is_none());
    let topics = names(&list);
    let built_in: Vec<&str> = BUILT_IN_TOPICS.iter().map(|topic| topic.topic).collect();
    assert_eq!(topics, built_in);
    assert_eq!(topics.len(), 14);
    let first = &list["topics"][0];
    assert_eq!(first["topic"], "agent.status");
    assert_eq!(first["owner"], "daemon");
    assert_eq!(first["to"], "space");
    assert_eq!(first["emitters"], serde_json::json!([]));
    assert_eq!(first["schema"]["type"], "object");
    assert_eq!(
        first["listeners"],
        serde_json::json!({"panels": [], "loaders": [], "agents": []})
    );
    assert!(
        audit.lines().is_empty(),
        "list_event_topics wrote an audit line"
    );
    let refused = tool(
        &server,
        &EventsApi::new(),
        "list_event_topics",
        r#"{"x":1}"#,
    );
    assert_eq!(code(&refused), "invalid_arguments");
}

#[test]
fn typescript_adds_types_after_truncated() {
    let (server, _) = server();
    let text = call_text(
        &server,
        &EventsApi::new(),
        "list_event_topics",
        r#"{"typescript":true}"#,
    );
    let reply: Value = serde_json::from_str(&text).unwrap();
    let inner = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        inner.contains(r#""truncated":false,"types":"#),
        "types does not follow truncated"
    );
    let list: Value = serde_json::from_str(inner).unwrap();
    let types = list["types"].as_str().unwrap();
    assert!(types.starts_with(BUILT_IN_TYPES));
    let plain = tool(
        &server,
        &EventsApi::new(),
        "list_event_topics",
        r#"{"typescript":false}"#,
    );
    assert!(plain.0.get("types").is_none());
}

fn listened(name: &str, listeners: Listeners) -> ListenedTopic {
    ListenedTopic {
        topic: name.to_owned(),
        listeners,
    }
}

#[test]
fn synthetic_listeners_are_listed() {
    let (server, _) = server();
    let api = EventsApi::listening(vec![
        listened(
            "agent/zeta",
            Listeners {
                panels: vec!["p1".to_owned()],
                loaders: Vec::new(),
                agents: vec!["fake:t1".to_owned()],
            },
        ),
        listened("agent/alpha", Listeners::default()),
    ]);
    let (list, _) = tool(&server, &api, "list_event_topics", r#"{"typescript":true}"#);
    let topics = names(&list);
    assert_eq!(&topics[14..], ["agent/alpha", "agent/zeta"]);
    let zeta = &list["topics"][15];
    assert_eq!(zeta["owner"], "agent");
    assert_eq!(zeta["schema"], Value::Null);
    assert_eq!(zeta["emitters"], serde_json::json!(["agent"]));
    assert_eq!(zeta["listeners"]["panels"], serde_json::json!(["p1"]));
    assert_eq!(zeta["listeners"]["agents"], serde_json::json!(["fake:t1"]));
    let types = list["types"].as_str().unwrap();
    assert!(types.contains("  \"agent/alpha\": unknown;\n"));
    assert!(types.contains("  \"agent/zeta\": unknown;\n"));
}

/// The `result` member of a reply: the encoded tool result, its MCP text wrapper included.
fn result_text(reply: &str) -> &str {
    let prefix = r#"{"jsonrpc":"2.0","id":1,"result":"#;
    reply
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix('}'))
        .expect("a result reply")
}

fn synthetic(count: usize) -> Vec<ListenedTopic> {
    (0..count)
        .map(|index| {
            listened(
                &format!("agent/t{index:05}"),
                Listeners {
                    panels: vec!["p\"\\q".to_owned()],
                    loaders: Vec::new(),
                    agents: vec!["fake:t1".to_owned()],
                },
            )
        })
        .collect()
}

#[test]
fn a_topic_list_at_its_cap_stays_under_768_kib_as_encoded_mcp_text() {
    let (server, _) = server();
    let count = 20_000;
    for typescript in [false, true] {
        let arguments = format!(r#"{{"typescript":{typescript}}}"#);
        let base_reply = call_text(&server, &EventsApi::new(), "list_event_topics", &arguments);
        let base = result_text(&base_reply).len();
        let api = EventsApi::listening(synthetic(count));
        let reply = call_text(&server, &api, "list_event_topics", &arguments);
        let result = result_text(&reply);
        assert!(result.len() < CAP, "{typescript}: {} bytes", result.len());
        let outer: Value = serde_json::from_str(&reply).unwrap();
        let text = outer["result"]["content"][0]["text"].as_str().unwrap();
        let list: Value = serde_json::from_str(text).unwrap();
        assert_eq!(list["truncated"], true, "{typescript}");
        let kept = names(&list);
        assert!(kept.len() > 14 && kept.len() < 14 + count, "{typescript}");
        let built_in: Vec<&str> = BUILT_IN_TOPICS.iter().map(|topic| topic.topic).collect();
        assert_eq!(kept[..14], built_in, "{typescript}");
        for (index, name) in kept[14..].iter().enumerate() {
            assert_eq!(*name, format!("agent/t{index:05}"), "a name prefix");
        }
        assert_eq!(list.get("types").is_some(), typescript);
        let each = (result.len() - base) / (kept.len() - 14);
        assert!(
            CAP - result.len() <= each + 1,
            "{typescript}: {} bytes short of the cap; one topic is {each}",
            CAP - result.len()
        );
    }
}

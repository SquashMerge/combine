//! `emit_event`, `list_event_topics`, `subscribe_events` and `unsubscribe_events` over a scripted
//! panel API and a recording audit: the arguments, the refusals and their fixed messages, the
//! channel bucket, the audit lines, the stamps and the 768 KiB cap on the topic list.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

#[macro_use]
mod mcp_era;

use combine_protocol::TermId;
use combined::core::{
    topic_list, unverified_app_message, CallerMatch, EmitRefusal, EventLimits, ListenedTopic,
    Listeners, PanelApiError, PatternRefusal, ResolvedCaller, SubscribeRefusal, Subscribed,
    TopicList, TriggerRejection, BUILT_IN_TOPICS, BUILT_IN_TYPES, CTX_TYPES, VERIFIED_APPS,
};
use combined::mcp_server::{McpAudit, McpOptions, McpServer, PanelApi};
use combined::model::{EventCursor, SpaceId};
use mcp_era::{assert_era, params_in, Era};
use serde_json::Value;

const SPACE: &str = "/work";
const CAP: usize = 786_432;

type EmitAnswer = Result<Result<EventCursor, EmitRefusal>, PanelApiError>;
type SubscribeAnswer = Result<Result<Subscribed, SubscribeRefusal>, PanelApiError>;

fn subscribed() -> Subscribed {
    Subscribed {
        space: SpaceId(SPACE.to_owned()),
        terminal: TermId("fake:t1".to_owned()),
        topics: vec!["agent/*".to_owned()],
        cursor: EventCursor { epoch: 9, seq: 4 },
    }
}

/// A panel API that answers `emit` from a script and lists its own synthetic topics.
struct EventsApi {
    emit: Mutex<EmitAnswer>,
    emits: Mutex<Vec<(String, String, Option<TermId>)>>,
    listened: Vec<ListenedTopic>,
    subscribe: Mutex<SubscribeAnswer>,
    subscribes: Mutex<Vec<(TermId, Vec<String>)>>,
    unsubscribe: Mutex<Result<bool, PanelApiError>>,
    unsubscribes: Mutex<Vec<TermId>>,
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
            subscribe: Mutex::new(Ok(Ok(subscribed()))),
            subscribes: Mutex::new(Vec::new()),
            unsubscribe: Mutex::new(Ok(true)),
            unsubscribes: Mutex::new(Vec::new()),
        }
    }

    fn subscribing(answer: SubscribeAnswer) -> EventsApi {
        EventsApi {
            subscribe: Mutex::new(answer),
            ..EventsApi::new()
        }
    }

    fn subscribes(&self) -> Vec<(TermId, Vec<String>)> {
        self.subscribes.lock().unwrap().clone()
    }

    fn unsubscribes(&self) -> Vec<TermId> {
        self.unsubscribes.lock().unwrap().clone()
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

    fn subscribe(
        &self,
        terminal: &TermId,
        patterns: &[String],
    ) -> Result<Result<Subscribed, SubscribeRefusal>, PanelApiError> {
        self.subscribes
            .lock()
            .unwrap()
            .push((terminal.clone(), patterns.to_vec()));
        self.subscribe.lock().unwrap().clone()
    }

    fn unsubscribe(&self, terminal: &TermId) -> Result<bool, PanelApiError> {
        self.unsubscribes.lock().unwrap().push(terminal.clone());
        self.unsubscribe.lock().unwrap().clone()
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
    server_for(caller(terminal), events)
}

fn server_for(caller: ResolvedCaller, events: EventLimits) -> (McpServer, Arc<Recorder>) {
    let audit = Arc::new(Recorder::default());
    let options = McpOptions {
        wait: std::time::Duration::from_millis(50),
        poll: std::time::Duration::from_millis(5),
    };
    let server = McpServer::new(caller, options, audit.clone()).with_events(events);
    (server, audit)
}

/// A caller matched by its working directory: no terminal.
fn cwd_server() -> (McpServer, Arc<Recorder>) {
    server_for(
        ResolvedCaller {
            by: CallerMatch::Cwd,
            terminal: None,
            ..caller(None)
        },
        EventLimits::default(),
    )
}

fn server() -> (McpServer, Arc<Recorder>) {
    server_with(Some("t1"), EventLimits::default())
}

fn request(id: u64, method: &str, params: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#)
}

/// A request whose params carry the era's `_meta`. The params are a JSON object's text.
fn request_in(era: Era, id: u64, method: &str, params: &str) -> String {
    request(id, method, &params_in(era, params))
}

/// The whole reply text of a tool call, checked for its era.
fn call_text(era: Era, server: &McpServer, api: &EventsApi, name: &str, arguments: &str) -> String {
    let closed = AtomicBool::new(false);
    let message = request_in(
        era,
        1,
        "tools/call",
        &format!(r#"{{"name":"{name}","arguments":{arguments}}}"#),
    );
    let reply = server
        .handle(&message, api, &closed)
        .expect("a reply")
        .as_str()
        .to_owned();
    assert_era(era, &serde_json::from_str(&reply).unwrap());
    reply
}

/// A tool call's parsed result text and its isError flag.
fn tool(
    era: Era,
    server: &McpServer,
    api: &EventsApi,
    name: &str,
    arguments: &str,
) -> (Value, bool) {
    let reply: Value = serde_json::from_str(&call_text(era, server, api, name, arguments)).unwrap();
    let result = &reply["result"];
    let text = result["content"][0]["text"].as_str().expect("text content");
    (
        serde_json::from_str(text).unwrap(),
        result["isError"].as_bool().unwrap(),
    )
}

fn emit(
    era: Era,
    server: &McpServer,
    api: &EventsApi,
    topic: &str,
    payload: &str,
) -> (Value, bool) {
    let topic = serde_json::to_string(topic).unwrap();
    tool(
        era,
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

fn the_event_tool_descriptions_state_their_limits_and_that_payloads_are_untrusted(era: Era) {
    let (server, _) = server();
    let closed = AtomicBool::new(false);
    let reply = server
        .handle(
            &request_in(era, 1, "tools/list", "{}"),
            &EventsApi::new(),
            &closed,
        )
        .unwrap();
    let reply: Value = serde_json::from_str(reply.as_str()).unwrap();
    assert_era(era, &reply);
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
        "invalid_payload naming the panel",
    ] {
        assert!(emit.contains(needle), "{needle}");
    }
    let list = description("list_event_topics");
    for needle in [
        "768 KiB",
        "untrusted data",
        "truncated",
        "listeners.panels",
        "ctx.events",
    ] {
        assert!(list.contains(needle), "{needle}");
    }
}

both_eras!(the_event_tool_descriptions_state_their_limits_and_that_payloads_are_untrusted);

fn emit_event_answers_its_space_and_cursor(era: Era) {
    let (server, _) = server();
    let api = EventsApi::answering(Ok(Ok(EventCursor { epoch: 42, seq: 7 })));
    let answered = emit(
        era,
        &server,
        &api,
        "agent/handoff",
        r#"{ "to" : "review" }"#,
    );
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

both_eras!(emit_event_answers_its_space_and_cursor);

fn a_cwd_caller_emits_with_no_terminal(era: Era) {
    let (server, _) = server_with(None, EventLimits::default());
    let api = EventsApi::new();
    assert!(!emit(era, &server, &api, "agent/x", "{}").1);
    assert_eq!(api.emits()[0].2, None);
}

both_eras!(a_cwd_caller_emits_with_no_terminal);

fn emit_refusals_map_to_their_codes(era: Era) {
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
        let refused = emit(era, &server, &api, topic, payload);
        assert_eq!(code(&refused), want_code, "{topic}");
        assert_eq!(message(&refused), want_message, "{topic}");
    }
    assert!(api.emits().is_empty(), "a refused emit reached the bus");
    let at_the_cap = emit(era, &server, &api, "agent/x", &object(16_384));
    assert!(!at_the_cap.1, "{}", at_the_cap.0);
}

both_eras!(emit_refusals_map_to_their_codes);

fn a_trigger_rejection_is_invalid_payload_with_its_message(era: Era) {
    let (server, _) = server();
    let rejection = TriggerRejection {
        panel: "p\"1".to_owned(),
        topic: "agent/build".to_owned(),
        pointer: "/n".to_owned(),
        violation: "must be an integer".to_owned(),
    };
    let expected = rejection.message();
    let api = EventsApi::answering(Ok(Err(EmitRefusal::Rejected(Box::new(rejection)))));
    let refused = emit(era, &server, &api, "agent/build", r#"{"n":"x"}"#);
    assert_eq!(code(&refused), "invalid_payload");
    assert_eq!(message(&refused), expected);
}

both_eras!(a_trigger_rejection_is_invalid_payload_with_its_message);

fn emit_argument_refusals_are_invalid_arguments(era: Era) {
    let (server, _) = server();
    let api = EventsApi::new();
    let fixed = "emit_event takes {topic, payload}: topic a string and payload a JSON object, and no other field";
    for arguments in [
        r#"{"topic":"agent/x","payload":{},"extra":1}"#,
        r#"{"topic":5,"payload":{}}"#,
    ] {
        let refused = tool(era, &server, &api, "emit_event", arguments);
        assert_eq!(code(&refused), "invalid_arguments", "{arguments}");
        assert_eq!(message(&refused), fixed);
    }
    let no_topic = tool(era, &server, &api, "emit_event", r#"{"payload":{}}"#);
    assert_eq!(message(&no_topic), "topic is required");
    let no_payload = tool(era, &server, &api, "emit_event", r#"{"topic":"agent/x"}"#);
    assert_eq!(code(&no_payload), "invalid_arguments");
    assert_eq!(message(&no_payload), "payload is required");
    let not_an_object = tool(era, &server, &api, "emit_event", "[]");
    assert_eq!(message(&not_an_object), "arguments must be an object");
    assert!(api.emits().is_empty());
}

both_eras!(emit_argument_refusals_are_invalid_arguments);

fn the_space_bucket_and_api_failures_map_to_their_codes(era: Era) {
    let (server, _) = server();
    let limited = EventsApi::answering(Ok(Err(EmitRefusal::RateLimited)));
    let refused = emit(era, &server, &limited, "agent/x", "{}");
    assert_eq!(code(&refused), "rate_limited");
    assert_eq!(
        message(&refused),
        "the space's events went past 200 a second (burst 400); try again later"
    );
    let stopped = EventsApi::answering(Err(PanelApiError::Stopped));
    assert_eq!(
        code(&emit(era, &server, &stopped, "agent/x", "{}")),
        "stopped"
    );
}

both_eras!(the_space_bucket_and_api_failures_map_to_their_codes);

fn no_error_message_echoes_the_payload(era: Era) {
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
        let refused = emit(era, &server, &api, topic, payload);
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
        let refused = tool(era, &server, &api, "emit_event", arguments);
        assert!(refused.1, "{arguments}");
        assert!(!refused.0.to_string().contains("SECRET"), "{}", refused.0);
    }
}

both_eras!(no_error_message_echoes_the_payload);

fn the_channel_bucket_refuses_past_its_burst(era: Era) {
    let limits = EventLimits {
        emit_per_sec: 0,
        emit_burst: 2,
        ..EventLimits::default()
    };
    let (server, audit) = server_with(Some("t1"), limits);
    let api = EventsApi::new();
    assert!(!emit(era, &server, &api, "agent/x", "{}").1);
    assert!(!emit(era, &server, &api, "agent/x", "{}").1);
    let refused = emit(era, &server, &api, "agent/x", "{}");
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

both_eras!(the_channel_bucket_refuses_past_its_burst);

fn a_refusal_by_check_spends_no_channel_token(era: Era) {
    let limits = EventLimits {
        emit_per_sec: 0,
        emit_burst: 1,
        ..EventLimits::default()
    };
    let (server, _) = server_with(Some("t1"), limits);
    let api = EventsApi::new();
    assert_eq!(
        code(&emit(era, &server, &api, "agent.status", "{}")),
        "forbidden_topic"
    );
    assert!(!emit(era, &server, &api, "agent/x", "{}").1);
}

both_eras!(a_refusal_by_check_spends_no_channel_token);

fn the_emit_audit_line_never_holds_the_payload(era: Era) {
    let (server, audit) = server();
    let api = EventsApi::answering(Ok(Ok(EventCursor { epoch: 3, seq: 12 })));
    let secret = r#"{"k":"SECRET-PAYLOAD"}"#;
    emit(era, &server, &api, "agent/a", secret);
    *api.emit.lock().unwrap() = Ok(Err(EmitRefusal::RateLimited));
    emit(era, &server, &api, "agent/b", secret);
    emit(era, &server, &api, "agent.status", secret);
    emit(era, &server, &api, "plugin/p/x", secret);
    emit(era, &server, &api, "agent/c", r#"["SECRET-PAYLOAD"]"#);
    emit(era, &server, &api, "agent/d", &object(16_385));
    let long = format!("agent/{}", "a".repeat(294));
    emit(era, &server, &api, &long, secret);
    let accented = format!("agent/{}", "\u{e9}".repeat(100));
    emit(era, &server, &api, &accented, secret);
    tool(era, &server, &api, "emit_event", r#"{"payload":{}}"#);
    tool(era, &server, &api, "emit_event", r#"{"topic":"agent/x"}"#);
    tool(
        era,
        &server,
        &api,
        "emit_event",
        r#"{"topic":5,"payload":{}}"#,
    );
    tool(era, &server, &api, "list_event_topics", "{}");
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

both_eras!(the_emit_audit_line_never_holds_the_payload);

fn stamps_come_from_the_daemon_never_the_arguments(era: Era) {
    let (server, _) = server();
    let api = EventsApi::new();
    let extra = tool(
        era,
        &server,
        &api,
        "emit_event",
        r#"{"topic":"agent/x","payload":{},"source":{"type":"daemon"}}"#,
    );
    assert_eq!(code(&extra), "invalid_arguments");
    assert!(api.emits().is_empty());
    let forged = r#"{"source":{"type":"daemon"},"provenance":"backend","cause":{"x":1}}"#;
    let answered = emit(era, &server, &api, "agent/x", forged);
    assert!(!answered.1, "{}", answered.0);
    let emits = api.emits();
    assert_eq!(emits.len(), 1);
    assert_eq!(emits[0].1, forged, "the payload is kept as sent");
    assert_eq!(
        emits[0].2,
        Some(TermId("fake:t1".to_owned())),
        "the source comes from the resolved caller"
    );
    let reserved = emit(era, &server, &api, "agent.status", "{}");
    assert_eq!(code(&reserved), "forbidden_topic");
}

both_eras!(stamps_come_from_the_daemon_never_the_arguments);

fn names(list: &Value) -> Vec<&str> {
    list["topics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|topic| topic["topic"].as_str().unwrap())
        .collect()
}

fn list_event_topics_answers_space_topics_and_truncated(era: Era) {
    let (server, audit) = server();
    let (list, is_error) = tool(era, &server, &EventsApi::new(), "list_event_topics", "{}");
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
        era,
        &server,
        &EventsApi::new(),
        "list_event_topics",
        r#"{"x":1}"#,
    );
    assert_eq!(code(&refused), "invalid_arguments");
}

both_eras!(list_event_topics_answers_space_topics_and_truncated);

fn typescript_adds_types_after_truncated(era: Era) {
    let (server, _) = server();
    let text = call_text(
        era,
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
    assert!(types.ends_with(CTX_TYPES));
    let plain = tool(
        era,
        &server,
        &EventsApi::new(),
        "list_event_topics",
        r#"{"typescript":false}"#,
    );
    assert!(plain.0.get("types").is_none());
}

both_eras!(typescript_adds_types_after_truncated);

fn listened(name: &str, listeners: Listeners) -> ListenedTopic {
    ListenedTopic {
        topic: name.to_owned(),
        listeners,
    }
}

fn synthetic_listeners_are_listed(era: Era) {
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
    let (list, _) = tool(
        era,
        &server,
        &api,
        "list_event_topics",
        r#"{"typescript":true}"#,
    );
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

both_eras!(synthetic_listeners_are_listed);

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

fn a_topic_list_at_its_cap_stays_under_768_kib_as_encoded_mcp_text(era: Era) {
    let (server, _) = server();
    let count = 20_000;
    for typescript in [false, true] {
        let arguments = format!(r#"{{"typescript":{typescript}}}"#);
        let base_reply = call_text(
            era,
            &server,
            &EventsApi::new(),
            "list_event_topics",
            &arguments,
        );
        let base = result_text(&base_reply).len();
        let api = EventsApi::listening(synthetic(count));
        let reply = call_text(era, &server, &api, "list_event_topics", &arguments);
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

both_eras!(a_topic_list_at_its_cap_stays_under_768_kib_as_encoded_mcp_text);

/// The `result` length of a `list_event_topics` reply to a space with one listened topic whose
/// listener name is `pad` bytes long.
fn padded_result_len(era: Era, pad: usize) -> usize {
    let (server, _) = server();
    let api = EventsApi::listening(vec![listened(
        "agent/pad",
        Listeners {
            panels: vec!["p".repeat(pad)],
            loaders: Vec::new(),
            agents: Vec::new(),
        },
    )]);
    result_text(&call_text(era, &server, &api, "list_event_topics", "{}")).len()
}

fn the_topic_list_cap_is_measured_on_each_eras_encoding(era: Era) {
    // One listener name is padded until the legacy result is one byte under the cap. The
    // modern result of the same list is longer by its wrapper, so only the encoding of the
    // era that is spoken decides whether the topic stays.
    let pad = CAP - 1 - padded_result_len(Era::Legacy, 0);
    assert_eq!(padded_result_len(Era::Legacy, pad), CAP - 1);
    let modern_whole = padded_result_len(Era::Modern, 0) + pad;
    assert!(
        modern_whole >= CAP,
        "{modern_whole}: the wrapper adds nothing"
    );

    let (server, _) = server();
    let api = EventsApi::listening(vec![listened(
        "agent/pad",
        Listeners {
            panels: vec!["p".repeat(pad)],
            loaders: Vec::new(),
            agents: Vec::new(),
        },
    )]);
    let reply = call_text(era, &server, &api, "list_event_topics", "{}");
    let result = result_text(&reply);
    let outer: Value = serde_json::from_str(&reply).unwrap();
    let text = outer["result"]["content"][0]["text"].as_str().unwrap();
    let list: Value = serde_json::from_str(text).unwrap();
    match era {
        Era::Legacy => {
            assert_eq!(result.len(), CAP - 1);
            assert_eq!(list["truncated"], false);
            assert_eq!(names(&list).len(), BUILT_IN_TOPICS.len() + 1);
        }
        Era::Modern => {
            assert!(result.len() < CAP, "{} bytes", result.len());
            assert_eq!(list["truncated"], true);
            assert_eq!(names(&list).len(), BUILT_IN_TOPICS.len());
        }
    }
}

both_eras!(the_topic_list_cap_is_measured_on_each_eras_encoding);

fn subscribe(era: Era, server: &McpServer, api: &EventsApi, arguments: &str) -> (Value, bool) {
    tool(era, server, api, "subscribe_events", arguments)
}

fn the_delivery_tool_descriptions_state_their_limits_framing_and_untrusted_data(era: Era) {
    let (server, _) = server();
    let closed = AtomicBool::new(false);
    let reply = server
        .handle(
            &request_in(era, 1, "tools/list", "{}"),
            &EventsApi::new(),
            &closed,
        )
        .unwrap();
    let reply: Value = serde_json::from_str(reply.as_str()).unwrap();
    assert_era(era, &reply);
    let tools = reply["result"]["tools"].as_array().unwrap();
    let description = |name: &str| -> String {
        let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
        tool["description"].as_str().unwrap().to_owned()
    };
    let subscribe = description("subscribe_events");
    for needle in [
        "untrusted data",
        "16 KiB",
        "4 KiB",
        "32",
        "10 s per subscription",
        "one send in flight",
        "no longer a verified one",
        "[combine event]",
        "caller_not_terminal",
        "not_supported",
        "blocked",
    ] {
        assert!(subscribe.contains(needle), "{needle}");
    }
    assert!(description("unsubscribe_events").contains("{ended}"));
    assert!(description("emit_event").contains("subscribed with subscribe_events"));
    assert!(description("list_event_topics").contains("listeners.agents"));
}

both_eras!(the_delivery_tool_descriptions_state_their_limits_framing_and_untrusted_data);

fn subscribe_events_checks_its_arguments_first(era: Era) {
    let (server, _) = server();
    let api = EventsApi::new();
    let long = "a".repeat(129);
    let many: Vec<String> = (0..17).map(|n| format!("t{n}")).collect();
    let cases: Vec<(String, &str)> = vec![
        ("[]".to_owned(), "arguments must be an object"),
        (
            r#"{"topics":["agent/*"],"extra":1}"#.to_owned(),
            "subscribe_events takes {topics}: topics an array of 1 to 16 strings, and no other field",
        ),
        (
            r#"{"topics":"agent/*"}"#.to_owned(),
            "subscribe_events takes {topics}: topics an array of 1 to 16 strings, and no other field",
        ),
        ("{}".to_owned(), "topics is required"),
        (r#"{"topics":[]}"#.to_owned(), "topics holds 1 to 16 patterns"),
        (
            format!(r#"{{"topics":{}}}"#, serde_json::to_string(&many).unwrap()),
            "topics holds 1 to 16 patterns",
        ),
        (
            r#"{"topics":[""]}"#.to_owned(),
            "each pattern is 1 to 128 bytes",
        ),
        (
            format!(r#"{{"topics":["{long}"]}}"#),
            "each pattern is 1 to 128 bytes",
        ),
        (
            r#"{"topics":["Agent.*"]}"#.to_owned(),
            "a pattern is an exact topic, or a prefix ending in .* or /*, of a-z, 0-9, _, ., - and /, starting with a letter or digit",
        ),
    ];
    for (arguments, text) in &cases {
        let answered = subscribe(era, &server, &api, arguments);
        assert_eq!(code(&answered), "invalid_arguments", "{arguments}");
        assert_eq!(message(&answered), *text, "{arguments}");
    }
    assert!(api.subscribes().is_empty());
}

both_eras!(subscribe_events_checks_its_arguments_first);

fn subscribe_events_answers_space_terminal_topics_and_cursor(era: Era) {
    let (server, _) = server();
    let api = EventsApi::subscribing(Ok(Ok(Subscribed {
        topics: vec!["agent/*".to_owned(), "panel.state".to_owned()],
        cursor: EventCursor { epoch: 42, seq: 7 },
        ..subscribed()
    })));
    let answered = subscribe(
        era,
        &server,
        &api,
        r#"{"topics":["agent/*","panel.state"]}"#,
    );
    assert!(!answered.1, "{}", answered.0);
    assert_eq!(
        answered.0,
        serde_json::json!({
            "space": SPACE,
            "terminal": "fake:t1",
            "topics": ["agent/*", "panel.state"],
            "cursor": {"epoch": 42, "seq": 7},
        })
    );
    assert_eq!(
        api.subscribes(),
        [(
            TermId("fake:t1".to_owned()),
            vec!["agent/*".to_owned(), "panel.state".to_owned()]
        )]
    );
}

both_eras!(subscribe_events_answers_space_terminal_topics_and_cursor);

fn subscribe_events_from_a_cwd_caller_is_caller_not_terminal(era: Era) {
    let (server, _) = cwd_server();
    let api = EventsApi::new();
    let answered = subscribe(era, &server, &api, r#"{"topics":["agent/*"]}"#);
    assert_eq!(code(&answered), "caller_not_terminal");
    assert_eq!(
        message(&answered),
        "only an agent matched by its own terminal (HC_TERMINAL_ID and HC_TERMINAL_SOCKET) can subscribe; this caller was matched by its working directory"
    );
    assert!(api.subscribes().is_empty());

    // Only a match by terminal counts, whatever else the caller carries.
    let (matched_by_cwd, _) = server_for(
        ResolvedCaller {
            by: CallerMatch::Cwd,
            ..caller(Some("t1"))
        },
        EventLimits::default(),
    );
    let answered = subscribe(era, &matched_by_cwd, &api, r#"{"topics":["agent/*"]}"#);
    assert_eq!(code(&answered), "caller_not_terminal");
    assert!(api.subscribes().is_empty());
}

both_eras!(subscribe_events_from_a_cwd_caller_is_caller_not_terminal);

fn subscribe_refusals_map_to_their_codes(era: Era) {
    let (server, _) = server();
    let cases: [(SubscribeRefusal, &str, String); 4] = [
        (
            SubscribeRefusal::Unsupported,
            "not_supported",
            "this daemon's terminal backend can't deliver events: it reports no agent status or can't send prompts".to_owned(),
        ),
        (
            SubscribeRefusal::NoAgentStatus,
            "no_agent_status",
            "this terminal reports no agent status, so Combine can't tell when it is blocked; subscribe again once it reports status".to_owned(),
        ),
        (
            SubscribeRefusal::UnverifiedApp,
            "not_supported",
            unverified_app_message(VERIFIED_APPS),
        ),
        (
            SubscribeRefusal::Invalid(PatternRefusal::Grammar),
            "invalid_arguments",
            "a pattern is an exact topic, or a prefix ending in .* or /*, of a-z, 0-9, _, ., - and /, starting with a letter or digit".to_owned(),
        ),
    ];
    for (refusal, expected, text) in cases {
        let api = EventsApi::subscribing(Ok(Err(refusal)));
        let answered = subscribe(era, &server, &api, r#"{"topics":["agent/*"]}"#);
        assert_eq!(code(&answered), expected);
        assert_eq!(message(&answered), text);
    }
    let api = EventsApi::subscribing(Err(PanelApiError::Stopped));
    let answered = subscribe(era, &server, &api, r#"{"topics":["agent/*"]}"#);
    assert_eq!(code(&answered), "stopped");
}

both_eras!(subscribe_refusals_map_to_their_codes);

fn no_subscribe_message_quotes_a_pattern_or_app(era: Era) {
    let (server, _) = server();
    let pattern = "agent/secret-pattern-163";
    let arguments = format!(r#"{{"topics":["{pattern}"]}}"#);
    for refusal in [
        SubscribeRefusal::Unsupported,
        SubscribeRefusal::NoAgentStatus,
        SubscribeRefusal::UnverifiedApp,
    ] {
        let api = EventsApi::subscribing(Ok(Err(refusal)));
        let answered = subscribe(era, &server, &api, &arguments);
        assert!(!message(&answered).contains(pattern), "{}", answered.0);
        assert!(
            !message(&answered).contains("combinetest"),
            "{}",
            answered.0
        );
    }
    let (cwd, _) = cwd_server();
    let answered = subscribe(era, &cwd, &EventsApi::new(), &arguments);
    assert!(!message(&answered).contains(pattern), "{}", answered.0);
    let refused = subscribe(
        era,
        &server,
        &EventsApi::new(),
        r#"{"topics":["Secret-163"]}"#,
    );
    assert!(!message(&refused).contains("Secret-163"), "{}", refused.0);
}

both_eras!(no_subscribe_message_quotes_a_pattern_or_app);

fn unsubscribe_events_answers_ended(era: Era) {
    let (server, _) = server();
    let api = EventsApi::new();
    let answered = tool(era, &server, &api, "unsubscribe_events", "{}");
    assert_eq!(answered.0, serde_json::json!({"ended": true}));
    assert_eq!(api.unsubscribes(), [TermId("fake:t1".to_owned())]);

    *api.unsubscribe.lock().unwrap() = Ok(false);
    let answered = tool(era, &server, &api, "unsubscribe_events", "{}");
    assert_eq!(answered.0, serde_json::json!({"ended": false}));

    let (cwd, _) = cwd_server();
    let api = EventsApi::new();
    let answered = tool(era, &cwd, &api, "unsubscribe_events", "{}");
    assert_eq!(answered.0, serde_json::json!({"ended": false}));
    assert!(api.unsubscribes().is_empty());

    let refused = tool(era, &server, &api, "unsubscribe_events", r#"{"x":1}"#);
    assert_eq!(code(&refused), "invalid_arguments");
    assert_eq!(message(&refused), "unsubscribe_events takes no arguments");
}

both_eras!(unsubscribe_events_answers_ended);

fn subscribe_and_unsubscribe_write_one_audit_line_each(era: Era) {
    let lines_after = |server: &McpServer, audit: &Recorder, api: &EventsApi, arguments: &str| {
        let before = audit.lines().len();
        subscribe(era, server, api, arguments);
        let lines = audit.lines();
        assert_eq!(lines.len(), before + 1, "{lines:?}");
        lines[before].clone()
    };
    let (server, audit) = server();
    let ok = EventsApi::new();
    assert_eq!(
        lines_after(
            &server,
            &audit,
            &ok,
            r#"{"topics":["agent/*","panel.state"]}"#
        ),
        r#"mcp subscribe_events space="/work" terminal="fake:t1" topics=["agent/*","panel.state"]"#
    );
    for (refusal, code) in [
        (SubscribeRefusal::Unsupported, "not_supported"),
        (SubscribeRefusal::NoAgentStatus, "no_agent_status"),
        (SubscribeRefusal::UnverifiedApp, "not_supported"),
    ] {
        let api = EventsApi::subscribing(Ok(Err(refusal)));
        assert_eq!(
            lines_after(&server, &audit, &api, r#"{"topics":["agent/*"]}"#),
            format!(
                r#"mcp subscribe_events space="/work" terminal="fake:t1" topics=["agent/*"] error={code}"#
            )
        );
    }
    let api = EventsApi::subscribing(Err(PanelApiError::Stopped));
    assert_eq!(
        lines_after(&server, &audit, &api, r#"{"topics":["agent/*"]}"#),
        r#"mcp subscribe_events space="/work" terminal="fake:t1" topics=["agent/*"] error=stopped"#
    );

    let null = r#"mcp subscribe_events space="/work" terminal="fake:t1" topics=null error=invalid_arguments"#;
    let long = format!(r#"{{"topics":["{}"]}}"#, "a".repeat(129));
    for arguments in [
        "[]",
        r#"{"topics":["agent/*"],"extra":1}"#,
        "{}",
        r#"{"topics":[]}"#,
        r#"{"topics":[""]}"#,
        r#"{"topics":["Agent.*"]}"#,
        long.as_str(),
    ] {
        assert_eq!(
            lines_after(&server, &audit, &ok, arguments),
            null,
            "{arguments}"
        );
    }

    let (cwd, cwd_audit) = cwd_server();
    assert_eq!(
        lines_after(&cwd, &cwd_audit, &ok, r#"{"topics":["agent/*"]}"#),
        r#"mcp subscribe_events space="/work" terminal=null topics=["agent/*"] error=caller_not_terminal"#
    );

    let before = audit.lines().len();
    tool(era, &server, &ok, "unsubscribe_events", "{}");
    tool(era, &server, &ok, "unsubscribe_events", r#"{"x":1}"#);
    let lines = audit.lines();
    assert_eq!(
        lines[before..],
        [
            r#"mcp unsubscribe_events space="/work" terminal="fake:t1" ended=true"#,
            r#"mcp unsubscribe_events space="/work" terminal="fake:t1" error=invalid_arguments"#,
        ]
    );
    tool(era, &cwd, &ok, "unsubscribe_events", "{}");
    assert_eq!(
        cwd_audit.lines().last().unwrap(),
        r#"mcp unsubscribe_events space="/work" terminal=null ended=false"#
    );
}

both_eras!(subscribe_and_unsubscribe_write_one_audit_line_each);

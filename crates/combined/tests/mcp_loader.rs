//! `run_loader` over a scripted loader API and a recording audit: the description, the fixed
//! argument refusals, the reply for each outcome and failure code, its sampling and 64 KiB cap,
//! the tool errors and the audit line (SPEC.md, MCP tools and Loader output).

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[macro_use]
mod mcp_era;

use combined::core::{
    CallerMatch, ClientRender, PanelApiError, PanelCreate, PanelList, PanelUpdate, PanelView,
    ResolvedCaller,
};
use combined::mcp_server::{McpAudit, McpOptions, McpServer, PanelApi};
use combined::model::SpaceId;
use combined::ports::{
    LoaderEngineError, LoaderFailure, LoaderOutput, LoaderRequest, LoaderRun, RecordSchema,
    RunErrorCode, Trace, TraceEntry, TraceKind, TraceOutcome,
};
use mcp_era::{assert_era, params_in, Era};
use serde_json::{json, Value};

const NOW: u64 = 1_700_000_000_000;
const AS_OF: &str = "2023-11-14T22:13:20.000Z";
const REPLY_PREFIX: &str = r#"{"jsonrpc":"2.0","id":1,"result":"#;
const REPLY_MAX: usize = 65_536;

type Answer = Result<LoaderRun, LoaderEngineError>;

/// A panel API whose only working call is `run_loader`, answering from a script.
struct LoaderApi {
    answer: Mutex<Answer>,
    requests: Mutex<Vec<LoaderRequest>>,
}

impl LoaderApi {
    fn answering(answer: Answer) -> LoaderApi {
        LoaderApi {
            answer: Mutex::new(answer),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn returning(output: LoaderOutput) -> LoaderApi {
        LoaderApi::answering(Ok(run_of(output)))
    }

    fn requests(&self) -> Vec<LoaderRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl PanelApi for LoaderApi {
    fn create(&self, _: PanelCreate) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn update(&self, _: &str, _: PanelUpdate) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn remove(&self, _: &str) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn status(&self, _: &str) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn list(&self) -> Result<PanelList, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn render_status(&self, _: &str) -> Result<Vec<ClientRender>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn run_loader(&self, request: LoaderRequest) -> Answer {
        self.requests.lock().unwrap().push(request);
        self.answer.lock().unwrap().clone()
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

fn server() -> (McpServer, Arc<Recorder>) {
    let audit = Arc::new(Recorder::default());
    let caller = ResolvedCaller {
        space: SpaceId("/work".to_owned()),
        slot: None,
        by: CallerMatch::Terminal,
        terminal: None,
        folder: None,
        agent_socket: None,
        agent_program: None,
    };
    let options = McpOptions {
        wait: Duration::from_millis(100),
        poll: Duration::from_millis(10),
    };
    (McpServer::new(caller, options, audit.clone()), audit)
}

fn run_of(output: LoaderOutput) -> LoaderRun {
    LoaderRun {
        output,
        trace: Trace::new(),
        finished_ms: NOW,
        stream: None,
    }
}

fn failed(code: RunErrorCode, summary: &str, message: Option<&str>) -> LoaderOutput {
    LoaderOutput::Failed(LoaderFailure {
        code,
        summary: summary.to_owned(),
        loader_message: message.map(str::to_owned),
    })
}

fn request_in(era: Era, method: &str, params: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{}}}"#,
        params_in(era, params)
    )
}

fn call_message(era: Era, arguments: &str) -> String {
    request_in(
        era,
        "tools/call",
        &format!(r#"{{"name":"run_loader","arguments":{arguments}}}"#),
    )
}

/// The whole reply text of a `run_loader` call, checked for its era.
fn raw_call(era: Era, server: &McpServer, api: &LoaderApi, arguments: &str) -> String {
    let closed = AtomicBool::new(false);
    let reply = server
        .handle(&call_message(era, arguments), api, &closed)
        .expect("a reply")
        .as_str()
        .to_owned();
    assert_era(era, &serde_json::from_str(&reply).unwrap());
    reply
}

/// The parsed text of a `run_loader` result and its `isError` flag.
fn call(era: Era, server: &McpServer, api: &LoaderApi, arguments: &str) -> (Value, bool) {
    let reply: Value = serde_json::from_str(&raw_call(era, server, api, arguments)).unwrap();
    let result = &reply["result"];
    let text = result["content"][0]["text"].as_str().expect("text content");
    (
        serde_json::from_str(text).unwrap(),
        result["isError"].as_bool().unwrap(),
    )
}

fn result_len(raw: &str) -> usize {
    assert!(
        raw.starts_with(REPLY_PREFIX),
        "{}",
        &raw[..80.min(raw.len())]
    );
    raw.len() - REPLY_PREFIX.len() - 1
}

fn log_line(n: usize) -> Value {
    json!({"at": "2023-11-14T22:13:20Z", "text": format!("line {n}")})
}

fn log_args(source: &str) -> String {
    json!({"source": source, "type": "combine/log@1"}).to_string()
}

fn logs(count: usize) -> LoaderOutput {
    let lines: Vec<Value> = (0..count).map(log_line).collect();
    LoaderOutput::Returned(Value::Array(lines).to_string())
}

fn error_of(reply: &Value) -> (&str, &str) {
    (
        reply["error"]["code"].as_str().unwrap(),
        reply["error"]["message"].as_str().unwrap(),
    )
}

fn run_loader_is_described_with_its_limits(era: Era) {
    let (server, _) = server();
    let closed = AtomicBool::new(false);
    let api = LoaderApi::returning(logs(0));
    let reply = server
        .handle(&request_in(era, "tools/list", "{}"), &api, &closed)
        .unwrap();
    let reply: Value = serde_json::from_str(reply.as_str()).unwrap();
    assert_era(era, &reply);
    let tool = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "run_loader")
        .expect("run_loader is listed");
    let description = tool["description"].as_str().unwrap();
    let heap = format!(
        "{} MiB heap",
        combined::adapters::loader::LOADER_MEMORY_LIMIT / (1024 * 1024)
    );
    let pool = format!(
        "Up to {} loaders run at once",
        combined::ports::LOADER_WORKERS
    );
    for needle in [
        "204,800",
        "16,384",
        "@combine/loader",
        "10 s",
        "time_limit_secs (10 to 30",
        heap.as_str(),
        pool.as_str(),
        "64 KiB",
        "busy",
        "makes no panel",
        "untrusted data",
        "onLines(ctx, lines)",
        "1 to 100 strings with no CR or LF",
        "100 ms and a 16 MiB heap",
    ] {
        assert!(description.contains(needle), "{needle}");
    }
    assert_eq!(tool["inputSchema"]["properties"]["lines"]["maxItems"], 100);
    let limit = &tool["inputSchema"]["properties"]["time_limit_secs"];
    assert_eq!(
        (&limit["minimum"], &limit["maximum"]),
        (&json!(10), &json!(30))
    );
    assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    assert_eq!(tool["inputSchema"]["required"], json!(["source", "type"]));
}

both_eras!(run_loader_is_described_with_its_limits);

fn argument_refusals_use_fixed_texts(era: Era) {
    let arguments_text = "run_loader takes {source, type, params, paging, columns, x_axis, y_axis, plugin, time_limit_secs, lines}: source and type strings, params a JSON object, paging {mode, key}, columns [{id, label, type, highlight}] with highlight an optional boolean, x_axis and plugin strings, y_axis {min, max} of numbers, time_limit_secs an integer, lines an array of strings, and no other field";
    let many_lines = json!({"source": "x", "type": "combine/log@1", "lines": vec!["l"; 101]});
    let long_source = "x".repeat(204_801);
    let long_params = format!(r#"{{"a":"{}"}}"#, "x".repeat(16_400));
    let params_len = long_params.len();
    let cases: Vec<(String, &str, String)> = vec![
        (
            "[]".to_owned(),
            "invalid_arguments",
            "arguments must be an object".to_owned(),
        ),
        (
            r#"{"source":1,"type":"combine/log@1"}"#.to_owned(),
            "invalid_arguments",
            arguments_text.to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","other":1}"#.to_owned(),
            "invalid_arguments",
            arguments_text.to_owned(),
        ),
        (
            r#"{"type":"combine/log@1"}"#.to_owned(),
            "invalid_arguments",
            "source is required".to_owned(),
        ),
        (
            r#"{"source":"x"}"#.to_owned(),
            "invalid_arguments",
            "type is required".to_owned(),
        ),
        (
            json!({"source": long_source, "type": "combine/log@1"}).to_string(),
            "invalid_arguments",
            "source is 204801 bytes; the limit is 204800".to_owned(),
        ),
        (
            format!(r#"{{"source":"x","type":"combine/log@1","params":{long_params}}}"#),
            "invalid_arguments",
            format!("params is {params_len} bytes of JSON text; the limit is 16384"),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","params":[1]}"#.to_owned(),
            "invalid_arguments",
            "params must be a JSON object".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","params":null}"#.to_owned(),
            "invalid_arguments",
            "params must be a JSON object".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/nope@1"}"#.to_owned(),
            "invalid_arguments",
            "type must be one of combine/row@1, combine/issue@1, combine/pull_request@1, combine/check@1, combine/log@1, combine/series@1, combine/issue_detail@1, combine/pull_request_detail@1, combine/diff@1, combine/object@1 and combine/page@1".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/row@1"}"#.to_owned(),
            "invalid_arguments",
            "combine/row@1 needs columns: 1 to 32 of {id, label, type}".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/series@1"}"#.to_owned(),
            "invalid_arguments",
            "combine/series@1 needs x_axis: time or category".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/series@1","x_axis":"time","y_axis":{"min":1,"max":1}}"#
                .to_owned(),
            "invalid_arguments",
            "y_axis is {min, max}: two numbers from -1e15 to 1e15, min below max and not almost the same".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","paging":{"mode":"append","key":"/ref"}}"#
                .to_owned(),
            "invalid_arguments",
            "combine/log@1 and combine/series@1 take no paging".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","plugin":"Bad Name"}"#.to_owned(),
            "invalid_arguments",
            "plugin is 1 to 64 bytes of a-z, 0-9, _, . and -".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","lines":null}"#.to_owned(),
            "invalid_arguments",
            "lines must be an array of 1 to 100 strings; omit it to run load".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","time_limit_secs":null}"#.to_owned(),
            "invalid_arguments",
            "time_limit_secs must be from 10 to 30".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","lines":["a"],"time_limit_secs":null}"#
                .to_owned(),
            "invalid_arguments",
            "time_limit_secs must be from 10 to 30".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","time_limit_secs":9}"#.to_owned(),
            "invalid_arguments",
            "time_limit_secs must be from 10 to 30".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","time_limit_secs":31}"#.to_owned(),
            "invalid_arguments",
            "time_limit_secs must be from 10 to 30".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","time_limit_secs":"20"}"#.to_owned(),
            "invalid_arguments",
            arguments_text.to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","lines":["a"],"time_limit_secs":20}"#
                .to_owned(),
            "invalid_arguments",
            "time_limit_secs can't go with lines: onLines has a limit of its own".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","lines":[1]}"#.to_owned(),
            "invalid_arguments",
            arguments_text.to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/issue@1","lines":["a"]}"#.to_owned(),
            "invalid_arguments",
            "lines goes only with type combine/log@1, combine/series@1 or combine/row@1: it tests \
             a streaming loader's onLines"
                .to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/row@1","columns":[{"id":"a","label":"A","type":"text"}],"paging":{"mode":"append","key":"/key"},"lines":["a"]}"#
                .to_owned(),
            "invalid_arguments",
            "lines can't go with paging: a paged table doesn't stream".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/row@1","columns":[{"id":"a","label":"A","type":"text","highlight":1}]}"#
                .to_owned(),
            "invalid_arguments",
            arguments_text.to_owned(),
        ),
        (
            json!({"source": "x", "type": "combine/series@1", "x_axis": "time",
                "lines": vec!["a"; 41]})
            .to_string(),
            "invalid_arguments",
            "lines holds 41 lines; onLines maps 1 to 40 at a time".to_owned(),
        ),
        (
            json!({"source": "x", "type": "combine/series@1", "x_axis": "time",
                "lines": ["x".repeat(65_537)]})
            .to_string(),
            "invalid_arguments",
            "lines[0] is 65537 bytes; a stream drops a line over 65536".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","lines":[]}"#.to_owned(),
            "invalid_arguments",
            "lines holds 0 lines; onLines maps 1 to 100 at a time".to_owned(),
        ),
        (
            many_lines.to_string(),
            "invalid_arguments",
            "lines holds 101 lines; onLines maps 1 to 100 at a time".to_owned(),
        ),
        (
            r#"{"source":"x","type":"combine/log@1","lines":["a","b\r\nc"]}"#.to_owned(),
            "invalid_arguments",
            "lines[1] holds a line end (CR or LF); a stream ends a line there, so give each \
             line as its own string"
                .to_owned(),
        ),
    ];
    let detail_paging_refusals = [
        "combine/issue_detail@1",
        "combine/pull_request_detail@1",
        "combine/diff@1",
        "combine/object@1",
        "combine/page@1",
    ]
    .map(|ty| {
        (
            json!({"source": "x", "type": ty, "paging": {"mode": "append", "key": "/ref"}})
                .to_string(),
            "invalid_arguments",
            format!("{ty} takes no paging"),
        )
    });
    for (arguments, code, message) in cases.into_iter().chain(detail_paging_refusals) {
        let (server, _) = server();
        let api = LoaderApi::returning(logs(0));
        let (reply, is_error) = call(era, &server, &api, &arguments);
        assert!(is_error, "{message}");
        assert_eq!(error_of(&reply), (code, message.as_str()));
        assert!(api.requests().is_empty(), "{message}");
    }
}

both_eras!(argument_refusals_use_fixed_texts);

fn a_valid_run_answers_ok_with_counts_and_a_sample(era: Era) {
    let (server, _) = server();
    let api = LoaderApi::returning(logs(3));
    let (reply, is_error) = call(
        era,
        &server,
        &api,
        r#"{"source":"export default () => []","type":"combine/log@1","params":{"a":1}}"#,
    );
    assert!(!is_error);
    let raw = raw_call(era, &server, &LoaderApi::returning(logs(3)), &log_args("x"));
    let outer: Value = serde_json::from_str(&raw).unwrap();
    let text = outer["result"]["content"][0]["text"].as_str().unwrap();
    let positions: Vec<usize> = [
        "outcome", "type", "error", "counts", "page", "as_of", "trace", "shown", "records",
        "errors",
    ]
    .iter()
    .map(|key| {
        let at = match *key {
            "records" | "errors" => format!("\"{key}\":["),
            _ => format!("\"{key}\":"),
        };
        text.rfind(&at).expect(key)
    })
    .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "{positions:?}"
    );
    assert_eq!(reply["outcome"], "ok");
    assert_eq!(reply["type"], "combine/log@1");
    assert_eq!(reply["error"], Value::Null);
    assert_eq!(reply["counts"], json!({"records": 3, "errors": 0}));
    assert_eq!(reply["page"], Value::Null);
    assert_eq!(reply["as_of"], AS_OF);
    assert_eq!(reply["shown"], json!({"records": 3, "errors": 0}));
    assert_eq!(
        reply["records"],
        json!([log_line(0), log_line(1), log_line(2)])
    );
    assert_eq!(reply["errors"], json!([]));
    assert_eq!(
        api.requests(),
        [LoaderRequest {
            checkout: None,
            page: None,
            source: "export default () => []".to_owned(),
            params: r#"{"a":1}"#.to_owned(),
            selection: None,
            allowed_cli: None,
            mcp_access: combined::ports::McpAccess::Denied,
            events: combined::ports::LoaderEvents::default(),
            stream_mode: combined::ports::StreamMode::Off,
            time_limit_secs: combined::model::TIME_LIMIT_DEFAULT_SECS,
            record_schema: Some(RecordSchema::Registry("combine/log@1".into())),
        }]
    );
    let api = LoaderApi::returning(logs(0));
    call(era, &server, &api, &log_args("x"));
    assert_eq!(api.requests()[0].params, "{}");
}

both_eras!(a_valid_run_answers_ok_with_counts_and_a_sample);

fn envelope(records: Vec<Value>, errors: Vec<Value>) -> LoaderOutput {
    LoaderOutput::Returned(
        json!({"type": "combine/log@1", "records": records, "errors": errors}).to_string(),
    )
}

fn source_error(n: usize) -> Value {
    json!({"source": format!("s{n}"), "code": "source_failed", "message": format!("m{n}")})
}

fn a_partial_run_and_an_empty_one_with_errors(era: Era) {
    let (server, audit) = server();
    let api = LoaderApi::returning(envelope(vec![log_line(0)], vec![source_error(0)]));
    let (reply, is_error) = call(era, &server, &api, &log_args("x"));
    assert!(!is_error);
    assert_eq!(reply["outcome"], "partial");
    assert_eq!(reply["error"], Value::Null);
    assert_eq!(reply["counts"], json!({"records": 1, "errors": 1}));
    assert_eq!(reply["errors"], json!([source_error(0)]));

    let api = LoaderApi::returning(envelope(Vec::new(), vec![source_error(0), source_error(1)]));
    let (reply, is_error) = call(era, &server, &api, &log_args("x"));
    assert!(!is_error);
    assert_eq!(reply["outcome"], "failed");
    assert_eq!(
        reply["error"],
        json!({
            "code": "empty_with_errors",
            "message": "the loader returned no records and 2 errors: a panel shows this as a failure and keeps its last good result",
            "loader_message": null,
            "index": null,
            "pointer": null,
        })
    );
    assert_eq!(reply["counts"], json!({"records": 0, "errors": 2}));
    assert_eq!(reply["errors"].as_array().unwrap().len(), 2);
    assert_eq!(
        audit.lines(),
        [
            r#"mcp run_loader space="/work" slot=null type="combine/log@1" outcome=partial records=1 errors=1"#,
            r#"mcp run_loader space="/work" slot=null type="combine/log@1" outcome=failed error=empty_with_errors"#,
        ]
    );
}

both_eras!(a_partial_run_and_an_empty_one_with_errors);

fn each_failure_code_maps_to_error_fields(era: Era) {
    for code in [
        RunErrorCode::LoaderError,
        RunErrorCode::TimeLimit,
        RunErrorCode::MemoryLimit,
        RunErrorCode::NotApproved,
    ] {
        let (server, _) = server();
        let api = LoaderApi::returning(failed(code, "the daemon says", Some("the loader says")));
        let (reply, is_error) = call(era, &server, &api, &log_args("x"));
        assert!(!is_error, "{code}");
        assert_eq!(reply["outcome"], "failed");
        assert_eq!(
            reply["error"],
            json!({
                "code": code.as_str(),
                "message": "the daemon says",
                "loader_message": "the loader says",
                "index": null,
                "pointer": null,
            })
        );
        assert_eq!(reply["counts"], Value::Null);
        assert_eq!(reply["page"], Value::Null);
        assert_eq!(reply["as_of"], Value::Null);
        assert_eq!(reply["shown"], json!({"records": 0, "errors": 0}));
        assert_eq!(reply["records"], json!([]));
    }
    let (server, _) = server();
    let broken = json!([log_line(0), {"at": "2023-11-14T22:13:20Z"}]).to_string();
    let api = LoaderApi::returning(LoaderOutput::Returned(broken));
    let (reply, _) = call(era, &server, &api, &log_args("x"));
    assert_eq!(reply["outcome"], "failed");
    assert_eq!(reply["error"]["code"], "invalid_output");
    assert_eq!(reply["error"]["index"], 1);
    assert_eq!(reply["error"]["pointer"], "/text");
    assert_eq!(reply["error"]["loader_message"], Value::Null);
    for output in [
        LoaderOutput::NoValue,
        LoaderOutput::NotJson,
        LoaderOutput::TooDeep,
    ] {
        let api = LoaderApi::returning(output);
        let (reply, is_error) = call(era, &server, &api, &log_args("x"));
        assert!(!is_error);
        assert_eq!(reply["error"]["code"], "invalid_output");
    }
}

both_eras!(each_failure_code_maps_to_error_fields);

fn the_reply_shows_at_most_20_records_and_5_errors(era: Era) {
    let (server, _) = server();
    let errors: Vec<Value> = (0..8).map(source_error).collect();
    let records: Vec<Value> = (0..25).map(log_line).collect();
    let api = LoaderApi::returning(envelope(records.clone(), errors.clone()));
    let (reply, _) = call(era, &server, &api, &log_args("x"));
    assert_eq!(reply["counts"], json!({"records": 25, "errors": 8}));
    assert_eq!(reply["shown"], json!({"records": 20, "errors": 5}));
    assert_eq!(reply["records"], json!(records[..20]));
    assert_eq!(reply["errors"], json!(errors[..5]));
}

both_eras!(the_reply_shows_at_most_20_records_and_5_errors);

fn row_args() -> String {
    json!({
        "source": "x",
        "type": "combine/row@1",
        "columns": (0..4).map(|n| json!({"id": format!("c{n}"), "label": "L", "type": "text"})).collect::<Vec<_>>(),
    })
    .to_string()
}

/// A row of four 1,950-byte cells: about 7.85 KiB of JSON text.
fn fat_row(n: usize) -> Value {
    let cells: serde_json::Map<String, Value> = (0..4)
        .map(|c| {
            (
                format!("c{c}"),
                Value::String(format!("{}{n}", "a".repeat(1_949))),
            )
        })
        .collect();
    json!({"key": format!("k{n}"), "cells": cells})
}

fn the_reply_stays_within_64_kib_and_keeps_whole_records(era: Era) {
    let (server, _) = server();
    let records: Vec<Value> = (0..20).map(fat_row).collect();
    for record in &records {
        let size = record.to_string().len();
        assert!((7_700..8_192).contains(&size), "{size}");
    }
    let output = LoaderOutput::Returned(Value::Array(records.clone()).to_string());
    let api = LoaderApi::returning(output);
    let raw = raw_call(era, &server, &api, &row_args());
    let len = result_len(&raw);
    assert!(len <= REPLY_MAX, "{len}");
    let reply: Value = serde_json::from_str(&raw).unwrap();
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let reply: Value = serde_json::from_str(text).unwrap();
    assert_eq!(reply["outcome"], "ok");
    assert_eq!(reply["counts"]["records"], 20);
    let shown = reply["records"].as_array().unwrap();
    assert!(!shown.is_empty() && shown.len() < 20);
    assert_eq!(reply["shown"]["records"], shown.len());
    assert_eq!(shown[..], records[..shown.len()]);
    let next = records[shown.len()].to_string();
    let escaped = serde_json::to_string(&next).unwrap().len();
    assert!(
        REPLY_MAX - len < escaped + 1,
        "{} >= {}",
        REPLY_MAX - len,
        escaped + 1
    );
}

both_eras!(the_reply_stays_within_64_kib_and_keeps_whole_records);

fn a_valid_large_issue_detail_counts_but_does_not_fit_the_sample(era: Era) {
    let (server, _) = server();
    let ty = "combine/issue_detail@1";
    let comment = |bytes| {
        json!({
            "author": "dev", "created_at": "2026-01-01T00:00:00Z", "body_markdown": "c".repeat(bytes)
        })
    };
    let mut detail = json!({
        "issue": {
            "ref": {"backend": "github", "site": "github.com", "scope": "o/r", "id": "1"},
            "title": "Issue", "state": "Open", "native_state": "open",
            "url": "https://github.com/o/r/issues/1", "assignees": [], "labels": [],
            "updated_at": "2026-01-01T00:00:00Z",
        },
        "body_markdown": "b".repeat(65_536),
        "comments": [comment(16_384), comment(16_384), comment(0)],
    });
    detail["comments"][2] = comment(102_400 - detail.to_string().len());
    assert_eq!(detail.to_string().len(), 102_400);
    let raw = json!({"type": ty, "records": [detail]}).to_string();
    let api = LoaderApi::returning(LoaderOutput::Returned(raw));
    let reply = raw_call(
        era,
        &server,
        &api,
        &json!({"source": "x", "type": ty}).to_string(),
    );
    assert!(result_len(&reply) <= REPLY_MAX);
    let outer: Value = serde_json::from_str(&reply).unwrap();
    assert_era(era, &outer);
    assert_eq!(outer["result"]["isError"], false);
    let body: Value =
        serde_json::from_str(outer["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["outcome"], "ok");
    assert_eq!(body["type"], ty);
    assert_eq!(body.get("error"), Some(&Value::Null));
    assert_eq!(body["counts"], json!({"records": 1, "errors": 0}));
    assert_eq!(body.get("page"), Some(&Value::Null));
    assert_eq!(body["shown"], json!({"records": 0, "errors": 0}));
    assert_eq!(body["records"], json!([]));
    assert_eq!(body["errors"], json!([]));
}

both_eras!(a_valid_large_issue_detail_counts_but_does_not_fit_the_sample);

fn run_loader_applies_detail_count_and_outcomes(era: Era) {
    let (server, _) = server();
    let fixture: BTreeMap<String, [Value; 2]> =
        serde_json::from_str(include_str!("fixtures/detail-admission.json")).unwrap();
    for (ty, items) in fixture {
        let args = json!({"source": "x", "type": ty}).to_string();
        for (count, errors, code) in [
            (0, vec![], None),
            (1, vec![], None),
            (2, vec![], Some("invalid_output")),
            (0, vec![source_error(0)], Some("empty_with_errors")),
        ] {
            let raw = json!({"type": ty, "records": items[..count], "errors": errors});
            let api = LoaderApi::returning(LoaderOutput::Returned(raw.to_string()));
            let (reply, is_error) = call(era, &server, &api, &args);
            assert!(!is_error, "{reply}");
            let requests = api.requests();
            assert_eq!(requests.len(), 1);
            assert!(requests[0].selection.is_none());
            assert_eq!(
                requests[0].record_schema,
                Some(RecordSchema::Registry(ty.clone()))
            );
            assert_eq!(reply["type"], ty);
            assert_eq!(
                reply["outcome"],
                if code.is_none() { "ok" } else { "failed" }
            );
            if let Some(code) = code {
                assert_eq!(reply["error"]["code"], code);
            } else {
                assert_eq!(reply["error"], Value::Null);
            }
            if count == 2 {
                assert_eq!(reply["error"]["pointer"], "/records");
                assert_eq!(reply["error"]["index"], Value::Null);
                assert!(reply["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("at most one record"));
                assert_eq!(reply["counts"], Value::Null);
                assert_eq!(reply["shown"], json!({"records": 0, "errors": 0}));
                assert_eq!(reply["records"], json!([]));
            } else {
                let counts = json!({"records": count, "errors": errors.len()});
                assert_eq!(reply["counts"], counts);
                assert_eq!(reply["shown"], counts);
                assert_eq!(reply["records"], raw["records"]);
            }
            assert_eq!(reply["errors"], raw["errors"]);
        }
    }
}

both_eras!(run_loader_applies_detail_count_and_outcomes);

fn a_reply_at_every_cap_still_fits(era: Era) {
    let (server, _) = server();
    let mut trace = Trace::new();
    for n in 0..70 {
        trace.record(TraceEntry {
            kind: TraceKind::Cli,
            label: format!("\"{n}\"").repeat(8),
            outcome: TraceOutcome::Ok,
        });
    }
    assert_eq!(trace.entries().len(), 64);
    let cursor = "\"".repeat(2_048);
    let quoted = "\"".repeat(512);
    let errors: Vec<Value> = (0..5)
        .map(|n| json!({"source": format!("{quoted}{n}"), "code": "source_failed", "message": quoted}))
        .collect();
    let text = json!({
        "type": "combine/row@1",
        "records": (0..20).map(fat_row).collect::<Vec<_>>(),
        "page": {"next_cursor": cursor, "truncated": true},
        "errors": errors,
    })
    .to_string();
    let mut run = run_of(LoaderOutput::Returned(text));
    run.trace = trace;
    let api = LoaderApi::answering(Ok(run));
    let arguments = json!({
        "source": "x",
        "type": "combine/row@1",
        "paging": {"mode": "append", "key": "/key"},
        "columns": (0..4).map(|n| json!({"id": format!("c{n}"), "label": "L", "type": "text"})).collect::<Vec<_>>(),
    })
    .to_string();
    let raw = raw_call(era, &server, &api, &arguments);
    assert!(result_len(&raw) <= REPLY_MAX, "{}", result_len(&raw));
    let reply: Value = serde_json::from_str(&raw).unwrap();
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let reply: Value = serde_json::from_str(text).unwrap();
    assert_eq!(reply["outcome"], "partial");
    assert_eq!(reply["counts"], json!({"records": 20, "errors": 5}));
    assert_eq!(reply["page"]["next_cursor"].as_str().unwrap().len(), 2_048);
    assert!(reply["trace"]["dropped"].as_u64().unwrap() > 0);
    let shown = &reply["shown"];
    assert_eq!(
        shown["records"].as_u64().unwrap() as usize,
        reply["records"].as_array().unwrap().len()
    );
    assert_eq!(
        shown["errors"].as_u64().unwrap() as usize,
        reply["errors"].as_array().unwrap().len()
    );
}

both_eras!(a_reply_at_every_cap_still_fits);

/// How many rows the padded replies hold: enough to reach 64 KiB with rows under the 8,192-byte
/// record limit.
const PADDED_ROWS: usize = 8;

/// [`PADDED_ROWS`] rows of four cells, every cell grown by an equal share of `pad` bytes and the
/// last one by what is left over, so that no row passes the 8,192 byte record limit.
fn padded_rows(pad: usize) -> LoaderOutput {
    let cells = PADDED_ROWS * 4;
    let mut records: Vec<Value> = (0..PADDED_ROWS).map(fat_row).collect();
    for (n, record) in records.iter_mut().enumerate() {
        for c in 0..4 {
            let rest = if n * 4 + c == cells - 1 {
                pad % cells
            } else {
                0
            };
            let extra = pad / cells + rest;
            let cell = record["cells"][format!("c{c}")]
                .as_str()
                .unwrap()
                .to_owned();
            record["cells"][format!("c{c}")] =
                Value::String(format!("{cell}{}", "a".repeat(extra)));
        }
        assert!(record.to_string().len() < 8_192);
    }
    LoaderOutput::Returned(Value::Array(records).to_string())
}

fn padded_reply(era: Era, pad: usize) -> String {
    let (server, _) = server();
    let api = LoaderApi::returning(padded_rows(pad));
    raw_call(era, &server, &api, &row_args())
}

fn the_64_kib_cap_is_measured_on_each_eras_encoding(era: Era) {
    // The cells are padded until the legacy result of all the rows is exactly the cap. The
    // modern result of the same rows is longer by its wrapper, so the last row stays only in the
    // legacy reply.
    let pad = REPLY_MAX - result_len(&padded_reply(Era::Legacy, 0));
    assert_eq!(result_len(&padded_reply(Era::Legacy, pad)), REPLY_MAX);
    let modern_whole = result_len(&padded_reply(Era::Modern, 0)) + pad;
    assert!(modern_whole > REPLY_MAX, "{modern_whole}");

    let raw = padded_reply(era, pad);
    let len = result_len(&raw);
    let reply: Value = serde_json::from_str(&raw).unwrap();
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let reply: Value = serde_json::from_str(text).unwrap();
    assert_eq!(reply["counts"]["records"], PADDED_ROWS);
    match era {
        Era::Legacy => {
            assert_eq!(len, REPLY_MAX);
            assert_eq!(reply["shown"]["records"], PADDED_ROWS);
        }
        Era::Modern => {
            assert!(len <= REPLY_MAX, "{len}");
            assert_eq!(reply["shown"]["records"], PADDED_ROWS - 1);
        }
    }
}

both_eras!(the_64_kib_cap_is_measured_on_each_eras_encoding);

fn busy_and_unavailable_are_tool_errors(era: Era) {
    for (answer, code) in [
        (LoaderEngineError::Busy { queued: 4 }, "busy"),
        (LoaderEngineError::LongBusy, "busy"),
        (
            LoaderEngineError::Unavailable("it died".to_owned()),
            "loader_unavailable",
        ),
    ] {
        let (server, audit) = server();
        let message = answer.to_string();
        let api = LoaderApi::answering(Err(answer));
        let (reply, is_error) = call(era, &server, &api, &log_args("x"));
        assert!(is_error);
        assert_eq!(error_of(&reply), (code, message.as_str()));
        assert_eq!(
            audit.lines(),
            [format!(
                r#"mcp run_loader space="/work" slot=null type="combine/log@1" error={code}"#
            )]
        );
    }
}

both_eras!(busy_and_unavailable_are_tool_errors);

fn the_default_panel_api_has_no_loader_engine(era: Era) {
    struct Bare;
    impl PanelApi for Bare {
        fn create(&self, _: PanelCreate) -> Result<PanelView, PanelApiError> {
            Err(PanelApiError::Stopped)
        }
        fn update(&self, _: &str, _: PanelUpdate) -> Result<PanelView, PanelApiError> {
            Err(PanelApiError::Stopped)
        }
        fn remove(&self, _: &str) -> Result<PanelView, PanelApiError> {
            Err(PanelApiError::Stopped)
        }
        fn status(&self, _: &str) -> Result<PanelView, PanelApiError> {
            Err(PanelApiError::Stopped)
        }
        fn list(&self) -> Result<PanelList, PanelApiError> {
            Err(PanelApiError::Stopped)
        }
        fn render_status(&self, _: &str) -> Result<Vec<ClientRender>, PanelApiError> {
            Err(PanelApiError::Stopped)
        }
    }
    let (server, _) = server();
    let closed = AtomicBool::new(false);
    let reply = server
        .handle(&call_message(era, &log_args("x")), &Bare, &closed)
        .unwrap();
    let reply: Value = serde_json::from_str(reply.as_str()).unwrap();
    assert_era(era, &reply);
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let body: Value = serde_json::from_str(text).unwrap();
    assert_eq!(body["error"]["code"], "loader_unavailable");
}

both_eras!(the_default_panel_api_has_no_loader_engine);

fn an_ext_block_needs_the_plugin_argument(era: Era) {
    let issue = json!({
        "ref": {"backend": "github", "site": "github.com", "scope": "o/r", "id": "1"},
        "title": "T",
        "state": "Open",
        "native_state": "open",
        "url": "https://example.com/1",
        "assignees": [],
        "labels": [],
        "updated_at": "2023-11-14T22:13:20Z",
        "ext": {"acme": {"n": 1}},
    });
    let output = LoaderOutput::Returned(json!([issue]).to_string());
    let (server, _) = server();
    let api = LoaderApi::returning(output.clone());
    let (without, _) = call(
        era,
        &server,
        &api,
        r#"{"source":"x","type":"combine/issue@1"}"#,
    );
    assert_eq!(without["error"]["code"], "invalid_output");
    assert_eq!(without["error"]["index"], 0);
    assert_eq!(without["error"]["pointer"], "/ext");
    let api = LoaderApi::returning(output);
    let (with, _) = call(
        era,
        &server,
        &api,
        r#"{"source":"x","type":"combine/issue@1","plugin":"acme"}"#,
    );
    assert_eq!(with["outcome"], "ok", "{with}");
}

both_eras!(an_ext_block_needs_the_plugin_argument);

fn no_message_echoes_loader_text(era: Era) {
    let secret = "SECRET-154";
    let (server, _) = server();
    let record = json!({"at": "2023-11-14T22:13:20Z", "text": 7, "note": secret});
    let api = LoaderApi::returning(LoaderOutput::Returned(json!([record]).to_string()));
    let (reply, _) = call(era, &server, &api, &log_args(secret));
    assert_eq!(reply["error"]["code"], "invalid_output");
    assert!(!reply.to_string().contains(secret));
    let api = LoaderApi::returning(LoaderOutput::Returned(
        json!({"type": "combine/log@1", "records": [], "extra": secret}).to_string(),
    ));
    let (reply, _) = call(era, &server, &api, &log_args(secret));
    assert!(!reply.to_string().contains(secret));
}

both_eras!(no_message_echoes_loader_text);

fn the_trace_is_in_the_reply(era: Era) {
    let (server, _) = server();
    let mut run = run_of(logs(1));
    run.trace.record(TraceEntry::denied(TraceKind::Cli));
    run.trace.record(TraceEntry::project_file(TraceOutcome::Ok));
    let expected: Value = serde_json::from_str(&run.trace.to_json()).unwrap();
    let api = LoaderApi::answering(Ok(run));
    let (reply, _) = call(era, &server, &api, &log_args("x"));
    assert_eq!(reply["trace"], expected);
    assert_eq!(reply["trace"]["entries"].as_array().unwrap().len(), 2);
    let api = LoaderApi::returning(logs(1));
    let (reply, _) = call(era, &server, &api, &log_args("x"));
    assert_eq!(reply["trace"], json!({"entries": [], "dropped": 0}));
}

both_eras!(the_trace_is_in_the_reply);

fn the_audit_line_never_holds_source_params_or_results(era: Era) {
    let (server, audit) = server();
    let record = json!({"at": "2023-11-14T22:13:20Z", "text": "RESULT-SECRET"});
    let output = LoaderOutput::Returned(json!([record]).to_string());
    let api = LoaderApi::returning(output);
    let arguments = json!({
        "source": "// SOURCE-SECRET",
        "type": "combine/log@1",
        "params": {"token": "PARAM-SECRET"},
    })
    .to_string();
    call(era, &server, &api, &arguments);
    let api = LoaderApi::returning(failed(
        RunErrorCode::LoaderError,
        "summary",
        Some("MESSAGE-SECRET"),
    ));
    call(era, &server, &api, &arguments);
    call(
        era,
        &server,
        &api,
        r#"{"source":"SOURCE-SECRET","type":"nope"}"#,
    );
    let lines = audit.lines();
    assert_eq!(
        lines,
        [
            r#"mcp run_loader space="/work" slot=null type="combine/log@1" outcome=ok records=1 errors=0"#,
            r#"mcp run_loader space="/work" slot=null type="combine/log@1" outcome=failed error=loader_error"#,
            r#"mcp run_loader space="/work" slot=null type=null error=invalid_arguments"#,
        ]
    );
    for line in lines {
        assert!(!line.contains("SECRET"), "{line}");
    }
}

both_eras!(the_audit_line_never_holds_source_params_or_results);

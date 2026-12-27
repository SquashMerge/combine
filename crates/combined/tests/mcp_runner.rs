#![cfg(feature = "test-support")]

#[path = "daemon_support/mcp_https.rs"]
mod mcp_https;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use combined::adapters::sources::{
    mcp_time, HttpsFixture, ManagedMcpRunner, McpCancel, McpCancelSender,
};
use combined::model::{parse_host_settings, HostSettings};
use combined::ports::{
    ApprovedMcp, McpArguments, McpExecution, McpFailure, McpGrants, McpProcess, McpProcessGroup,
    McpProcessLaunch, McpProcessSpawner, McpRunner, McpSpawnFailure, McpTool,
};
use mcp_https::{HttpsServer, Reply, Request, CA_PEM};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe::{Receiver, Sender};
use tokio::sync::watch;

const WAIT: Duration = Duration::from_secs(4);
const FIXTURE_ENV: &str = "COMBINE_TEST_RUNNER_BEARER";
const FIXTURE_BEARER: &str = "combine-runner-fixture";

// The test binary owns both ends of the connection in the child. No test changes
// its process environment, and the other transport tests may run concurrently.
async fn with_fixture_bearer(name: &'static str) -> bool {
    if std::env::var(FIXTURE_ENV).as_deref() == Ok(FIXTURE_BEARER) {
        return true;
    }
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env(FIXTURE_ENV, FIXTURE_BEARER)
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{name} fixture subprocess failed: {stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

struct NeverSpawn;

impl McpProcessSpawner for NeverSpawn {
    fn spawn(&self, _: McpProcessLaunch<'_>) -> Result<McpProcess, McpSpawnFailure> {
        panic!("HTTPS does not spawn a child");
    }
}

fn settings(servers: Vec<Value>, tools: &[&str]) -> HostSettings {
    let mut file = json!({"version":1,"mcp":{"servers":servers}});
    let parsed = parse_host_settings(&file.to_string()).unwrap();
    let approvals = parsed
        .mcp()
        .servers()
        .iter()
        .map(|server| {
            (
                server.label.clone(),
                json!({"hash":server.definition_hash,"tools":tools}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    file["mcp"]["approvals"] = Value::Object(approvals);
    parse_host_settings(&file.to_string()).unwrap()
}

fn approve(grants: &mut McpGrants, settings: &HostSettings, label: &str) -> ApprovedMcp {
    grants.publish(settings, || {});
    ApprovedMcp::new(
        grants
            .get(&McpTool::new(label, "issues.Read").unwrap())
            .unwrap(),
    )
}

fn http_settings(server: &HttpsServer) -> HostSettings {
    settings(
        vec![
            json!({"label":"remote","transport":"http","url":server.uri,"bearer_env":FIXTURE_ENV}),
        ],
        &["issues.Read"],
    )
}

fn http_runner(server: &HttpsServer) -> ManagedMcpRunner {
    ManagedMcpRunner::new(None, Arc::new(NeverSpawn))
        .with_https_fixture(HttpsFixture::new(&server.uri, CA_PEM).unwrap())
}

fn execution(
    approved: ApprovedMcp,
    args: Value,
    duration: Duration,
) -> (McpCancelSender, McpExecution) {
    let (cancel, cancelled) = McpCancel::channel();
    (
        cancel,
        McpExecution {
            approved,
            arguments: McpArguments::new(args).unwrap(),
            deadline: mcp_time(Instant::now() + duration),
            cancel: Arc::new(cancelled),
            stdio: None,
        },
    )
}

#[tokio::test]
async fn https_status_uses_headers_without_replay() {
    if !with_fixture_bearer("https_status_uses_headers_without_replay").await {
        return;
    }
    for method in ["POST", "GET"] {
        for (status, expected) in [
            ("401 Unauthorized", McpFailure::AuthRequired),
            ("403 Forbidden", McpFailure::Failed),
        ] {
            for challenge in [
                None,
                Some(&b"Bearer realm=\"fixture\""[..]),
                Some(&[0x80][..]),
            ] {
                let (_release, hold) = watch::channel(false);
                let server = HttpsServer::start(move |request| {
                    let hold = hold.clone();
                    async move {
                        match request.rpc_method() {
                            Some("initialize") => initialize(&request, method == "GET"),
                            Some("notifications/initialized") => Reply::status("202 Accepted"),
                            _ if request.method == method => {
                                let mut reply = Reply::status(status);
                                if let Some(challenge) = challenge {
                                    reply.headers.push(("WWW-Authenticate", challenge.to_vec()));
                                }
                                reply.body = vec![b'x'; 4096];
                                reply.hold = Some(hold);
                                reply
                            }
                            Some("tools/call") => Reply::status("202 Accepted"),
                            _ => Reply::status("405 Method Not Allowed"),
                        }
                    }
                })
                .await;
                let result = fetch(&server).await;
                assert_eq!(result.err(), Some(expected), "{method} {status}");
                let ledger = server.requests();
                let refused = ledger
                    .iter()
                    .filter(|r| {
                        if method == "GET" {
                            r.method == "GET"
                        } else {
                            r.rpc_method() == Some("tools/call")
                        }
                    })
                    .count();
                assert_eq!(refused, 1, "{method} {status}");
                if method == "GET" {
                    let get = ledger.iter().find(|r| r.method == "GET").unwrap();
                    assert_eq!(
                        get.headers.get("mcp-protocol-version").map(String::as_str),
                        Some("2025-11-25")
                    );
                    assert_eq!(
                        get.headers.get("mcp-session-id").map(String::as_str),
                        Some("combine-fixture")
                    );
                }
                assert!(tool_posts(&ledger) <= 1);
                assert!(!ledger.iter().any(|r| r.method == "DELETE"));
            }
        }
    }
}

fn initialize(request: &Request, session: bool) -> Reply {
    if session {
        request.initialize_session()
    } else {
        Reply::json(request.initialize())
    }
}

fn tool_posts(ledger: &[Request]) -> usize {
    ledger
        .iter()
        .filter(|request| request.rpc_method() == Some("tools/call"))
        .count()
}

async fn fetch(server: &HttpsServer) -> Result<Value, McpFailure> {
    let runner = http_runner(server);
    let mut grants = McpGrants::default();
    let approved = approve(&mut grants, &http_settings(server), "remote");
    let (_cancel, call) = execution(approved, json!({}), WAIT);
    let result = runner.execute(call).await.map(|result| result.value);
    runner.shutdown().await;
    result
}

#[tokio::test]
async fn https_joins_after_initialize_error_without_sending_initialized() {
    if !with_fixture_bearer("https_joins_after_initialize_error_without_sending_initialized").await
    {
        return;
    }
    let server = HttpsServer::start(|request| async move {
        Reply::json(json!({
            "jsonrpc":"2.0", "id":request.body["id"],
            "error":{"code":-32603,"message":"fixture initialize failure"}
        }))
        .session()
    })
    .await;
    let result = tokio::time::timeout(WAIT + Duration::from_secs(1), fetch(&server))
        .await
        .expect("the worker must join even if the service never sends initialized");
    assert_eq!(result, Err(McpFailure::Failed));
    let ledger = server.requests();
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].rpc_method(), Some("initialize"));
}

#[tokio::test]
async fn one_tool_send_and_joined_startup_cancel() {
    if !with_fixture_bearer("one_tool_send_and_joined_startup_cancel").await {
        return;
    }
    for reply in [
        json!({"resultType":"input_required","requestState":"keep-private"}),
        json!({
            "resultType":"task","taskId":"fixture-task","status":"working",
            "createdAt":"2026-12-12T00:00:00Z","lastUpdatedAt":"2026-12-12T00:00:00Z",
            "ttlMs":null
        }),
    ] {
        let server = HttpsServer::start(move |request| {
            let reply = reply.clone();
            async move {
                match request.rpc_method() {
                    Some("initialize") => initialize(&request, false),
                    Some("notifications/initialized") => Reply::status("202 Accepted"),
                    Some("tools/call") => Reply::json(request.respond(reply)),
                    _ => Reply::status("405 Method Not Allowed"),
                }
            }
        })
        .await;
        assert_eq!(fetch(&server).await, Err(McpFailure::Failed));
        assert_eq!(tool_posts(&server.requests()), 1);
        assert_eq!(server.requests().len(), 3);
    }

    let (_release, held) = watch::channel(false);
    let server = HttpsServer::start(move |request| {
        let held = held.clone();
        async move {
            let mut response = initialize(&request, true);
            response.hold = Some(held);
            response
        }
    })
    .await;
    let mut fixture = HttpsFixture::new(&server.uri, CA_PEM).unwrap();
    let mut close = fixture.observe_close();
    let runner =
        Arc::new(ManagedMcpRunner::new(None, Arc::new(NeverSpawn)).with_https_fixture(fixture));
    let mut grants = McpGrants::default();
    let approved = approve(&mut grants, &http_settings(&server), "remote");
    let (cancel, call) = execution(approved, json!({}), WAIT);
    let task = tokio::spawn({
        let runner = Arc::clone(&runner);
        async move { runner.execute(call).await }
    });
    server
        .wait_for(|requests| {
            requests
                .iter()
                .any(|r| r.rpc_method() == Some("initialize"))
        })
        .await;
    cancel.cancel();
    tokio::time::timeout(WAIT, close.before.reached.wait_for(|reached| *reached))
        .await
        .unwrap()
        .unwrap();
    assert!(!*close.joined.reached.borrow());
    assert!(!*close.done.borrow());
    assert!(!task.is_finished());
    close.before.release();
    tokio::time::timeout(WAIT, close.joined.reached.wait_for(|reached| *reached))
        .await
        .unwrap()
        .unwrap();
    assert!(!*close.done.borrow());
    assert!(!task.is_finished());
    close.joined.release();
    assert_eq!(task.await.unwrap().err(), Some(McpFailure::Cancelled));
    assert!(*close.done.borrow());
    runner.shutdown().await;
    assert_eq!(
        server.requests().len(),
        1,
        "startup cancellation must not send DELETE or control POSTs"
    );
}

#[tokio::test]
async fn https_expired_session_404_never_replays_and_next_fetch_initializes() {
    if !with_fixture_bearer("https_expired_session_404_never_replays_and_next_fetch_initializes")
        .await
    {
        return;
    }
    let tools = Arc::new(AtomicUsize::new(0));
    let server = HttpsServer::start(move |request| {
        let tools = Arc::clone(&tools);
        async move {
            match request.rpc_method() {
                Some("initialize") => initialize(&request, true),
                Some("notifications/initialized") => Reply::status("202 Accepted"),
                Some("tools/call") if tools.fetch_add(1, Ordering::SeqCst) == 0 => {
                    Reply::status("404 Not Found")
                }
                Some("tools/call") => Reply::json(request.respond(json!({"content":[]}))),
                _ if request.method == "DELETE" => Reply::status("204 No Content"),
                _ => Reply::status("405 Method Not Allowed"),
            }
        }
    })
    .await;
    let runner = http_runner(&server);
    let mut grants = McpGrants::default();
    let approved = approve(&mut grants, &http_settings(&server), "remote");
    let (_cancel, call) = execution(approved.clone(), json!({}), WAIT);
    assert_eq!(runner.execute(call).await.err(), Some(McpFailure::Failed));
    let ledger = server.requests();
    assert_eq!(tool_posts(&ledger), 1);
    assert_eq!(
        ledger
            .iter()
            .filter(|r| r.rpc_method() == Some("initialize"))
            .count(),
        1
    );
    assert!(!ledger.iter().any(|r| r.method == "DELETE"));
    assert!(ledger.iter().filter(|r| r.method == "GET").count() <= 1);
    let (_cancel, call) = execution(approved, json!({}), WAIT);
    assert_eq!(
        runner.execute(call).await.unwrap().value,
        json!({"content":[],"structuredContent":null})
    );
    runner.shutdown().await;
    let ledger = server.requests();
    assert_eq!(tool_posts(&ledger), 2);
    assert_eq!(
        ledger
            .iter()
            .filter(|r| r.rpc_method() == Some("initialize"))
            .count(),
        2
    );
    assert_eq!(ledger.iter().filter(|r| r.method == "DELETE").count(), 1);
}

#[derive(Clone, Copy, Debug)]
enum ReplyPath {
    Json { size: usize, chunked: bool },
    Associated { size: usize },
    AcceptedGet { size: usize },
    AcceptedEof,
    AcceptedControlEof,
    OptionalGetEof,
}

const CAP: usize = 1_048_576;

fn pad_sse(mut reply: Reply, size: usize) -> Reply {
    reply.body.truncate(reply.body.len() - 2);
    // The field and its newline are the event bytes; the empty separator is framing.
    reply.body.resize(size - 1, b' ');
    reply.body.extend_from_slice(b"\n\n");
    reply
}

#[tokio::test]
async fn https_caps_and_get_reply_scope() {
    if !with_fixture_bearer("https_caps_and_get_reply_scope").await {
        return;
    }
    for (path, expected) in [
        (
            ReplyPath::Json {
                size: CAP,
                chunked: false,
            },
            true,
        ),
        (
            ReplyPath::Json {
                size: CAP + 1,
                chunked: false,
            },
            false,
        ),
        (
            ReplyPath::Json {
                size: CAP,
                chunked: true,
            },
            true,
        ),
        (
            ReplyPath::Json {
                size: CAP + 1,
                chunked: true,
            },
            false,
        ),
        (ReplyPath::Associated { size: CAP }, true),
        (ReplyPath::Associated { size: CAP + 1 }, false),
        (ReplyPath::AcceptedGet { size: CAP }, true),
        (ReplyPath::AcceptedGet { size: CAP + 1 }, false),
        (ReplyPath::AcceptedEof, false),
        (ReplyPath::AcceptedControlEof, false),
        (ReplyPath::OptionalGetEof, true),
    ] {
        let (tool, get) = watch::channel(None);
        let (get_arrived, arrived) = watch::channel(false);
        let server = HttpsServer::start(move |request| {
            let tool = tool.clone();
            let mut get = get.clone();
            let get_arrived = get_arrived.clone();
            let mut arrived = arrived.clone();
            async move {
                match request.rpc_method() {
                    Some("initialize") => initialize(&request, true),
                    Some("notifications/initialized") => Reply::status("202 Accepted"),
                    Some("tools/call") => {
                        let _ = arrived.wait_for(|arrived| *arrived).await;
                        let result = request
                            .respond(json!({"content":[],"structuredContent":{"found":true}}));
                        tool.send_replace(Some(result.clone()));
                        match path {
                            ReplyPath::Json { size, chunked } => {
                                let mut reply = Reply::json(result);
                                reply.body.resize(size, b' ');
                                reply.chunked = chunked;
                                reply
                            }
                            ReplyPath::Associated { size } => pad_sse(Reply::sse(result), size),
                            ReplyPath::OptionalGetEof => Reply::json(result),
                            _ => Reply::status("202 Accepted"),
                        }
                    }
                    _ if request.method == "GET" => {
                        get_arrived.send_replace(true);
                        match path {
                            ReplyPath::AcceptedGet { size } => {
                                let reply = matching_reply(&mut get).await;
                                pad_sse(Reply::sse(reply), size)
                            }
                            ReplyPath::AcceptedControlEof => {
                                let mut reply = Reply::sse(matching_reply(&mut get).await);
                                reply.body.splice(0..0, b"event: ping\n".iter().copied());
                                reply
                            }
                            ReplyPath::AcceptedEof | ReplyPath::OptionalGetEof => {
                                let mut reply = Reply::status("200 OK");
                                reply.content_type = "text/event-stream";
                                reply
                            }
                            _ => Reply::status("405 Method Not Allowed"),
                        }
                    }
                    _ => Reply::status("204 No Content"),
                }
            }
        })
        .await;
        let result = fetch(&server).await;
        if expected {
            assert_eq!(
                result,
                Ok(json!({"content":[],"structuredContent":{"found":true}})),
                "{path:?}"
            );
        } else {
            assert_eq!(result, Err(McpFailure::Failed), "{path:?}");
        }
        let ledger = server.requests();
        assert_eq!(tool_posts(&ledger), 1);
        assert_eq!(ledger.iter().filter(|r| r.method == "GET").count(), 1);
        assert_eq!(
            ledger.iter().filter(|r| r.method == "DELETE").count(),
            usize::from(expected)
        );
    }
}

async fn matching_reply(get: &mut watch::Receiver<Option<Value>>) -> Value {
    get.wait_for(Option::is_some)
        .await
        .unwrap()
        .clone()
        .unwrap()
}

#[tokio::test]
async fn https_common_get_cannot_win_before_post_owns_the_reply() {
    if !with_fixture_bearer("https_common_get_cannot_win_before_post_owns_the_reply").await {
        return;
    }
    for (associated, oversized) in [(false, false), (false, true), (true, false), (true, true)] {
        let (tool, get) = watch::channel(None);
        let (release, hold_post) = watch::channel(false);
        let server = HttpsServer::start(move |request| {
            let tool = tool.clone();
            let mut get = get.clone();
            let mut hold_post = hold_post.clone();
            async move {
                match request.rpc_method() {
                    Some("initialize") => initialize(&request, true),
                    Some("notifications/initialized") => Reply::status("202 Accepted"),
                    Some("tools/call") => {
                        tool.send_replace(Some(request.respond(json!({
                            "content":[], "structuredContent":{"origin":"get"}
                        }))));
                        let _ = hold_post.wait_for(|release| *release).await;
                        let result = request.respond(json!({
                            "content":[], "structuredContent":{"origin":"post"}
                        }));
                        if associated {
                            let reply = Reply::sse(result);
                            if oversized {
                                pad_sse(reply, CAP + 1)
                            } else {
                                reply
                            }
                        } else {
                            let mut reply = Reply::json(result);
                            if oversized {
                                reply.body.resize(CAP + 1, b' ');
                            }
                            reply
                        }
                    }
                    _ if request.method == "GET" => Reply::sse(matching_reply(&mut get).await),
                    _ => Reply::status("204 No Content"),
                }
            }
        })
        .await;
        let mut fixture = HttpsFixture::new(&server.uri, CA_PEM).unwrap();
        let mut observed = fixture.observe_exchange();
        observed.allow_delivery();
        observed.resolving.release();
        let (_grants, _cancel, task) = start_http(&server, fixture);
        reached(&mut observed.matching_get).await;
        assert!(
            !task.is_finished(),
            "GET settled the call during an unclassified POST"
        );
        release.send_replace(true);
        let result = tokio::time::timeout(WAIT, task).await.unwrap().unwrap();
        if oversized {
            assert_eq!(result.err(), Some(McpFailure::Failed));
        } else {
            assert_eq!(result.unwrap().value["structuredContent"]["origin"], "post");
        }
        let ledger = server.requests();
        assert_eq!(tool_posts(&ledger), 1);
        assert_eq!(ledger.iter().filter(|r| r.method == "GET").count(), 1);
        assert_eq!(
            ledger.iter().filter(|r| r.method == "DELETE").count(),
            usize::from(!oversized)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn https_typed_headers_win_over_a_generic_service_completion() {
    if !with_fixture_bearer("https_typed_headers_win_over_a_generic_service_completion").await {
        return;
    }
    let (release_headers, hold_headers) = watch::channel(false);
    let (_release_body, hold_body) = watch::channel(false);
    let server = HttpsServer::start(move |request| {
        let mut hold_headers = hold_headers.clone();
        let hold_body = hold_body.clone();
        async move {
            match request.rpc_method() {
                Some("initialize") => initialize(&request, true),
                Some("notifications/initialized") => Reply::status("202 Accepted"),
                Some("tools/call") => {
                    Reply::json(request.respond(json!({"content":[],"isError":true})))
                }
                _ if request.method == "GET" => {
                    let _ = hold_headers.wait_for(|release| *release).await;
                    let mut reply = Reply::status("401 Unauthorized");
                    reply.body = vec![b'x'; 4096];
                    reply.hold = Some(hold_body);
                    reply
                }
                _ => Reply::status("405 Method Not Allowed"),
            }
        }
    })
    .await;
    let mut fixture = HttpsFixture::new(&server.uri, CA_PEM).unwrap();
    let mut observed = fixture.observe_exchange();
    observed.allow_delivery();
    let (_grants, _cancel, task) = start_http(&server, fixture);
    reached(&mut observed.resolving.reached).await;
    assert!(!*observed.refused_headers.borrow());
    release_headers.send_replace(true);
    reached(&mut observed.refused_headers).await;
    observed.resolving.release();
    assert_eq!(
        tokio::time::timeout(WAIT, task)
            .await
            .unwrap()
            .unwrap()
            .err(),
        Some(McpFailure::AuthRequired)
    );
    let ledger = server.requests();
    assert_eq!(tool_posts(&ledger), 1);
    assert_eq!(ledger.iter().filter(|r| r.method == "GET").count(), 1);
    assert!(!ledger.iter().any(|r| r.method == "DELETE"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn https_cancellation_joins_with_a_full_service_proxy_and_sse_flood() {
    if !with_fixture_bearer("https_cancellation_joins_with_a_full_service_proxy_and_sse_flood")
        .await
    {
        return;
    }
    let (tool, get) = watch::channel(None);
    let server = HttpsServer::start(move |request| {
        let tool = tool.clone();
        let mut get = get.clone();
        async move {
            match request.rpc_method() {
                Some("initialize") => initialize(&request, true),
                Some("notifications/initialized") => Reply::status("202 Accepted"),
                Some("tools/call") => {
                    tool.send_replace(Some(request.respond(json!({"content":[]}))));
                    Reply::status("202 Accepted")
                }
                _ if request.method == "GET" => {
                    let matching = matching_reply(&mut get).await;
                    let mut reply = Reply::sse(matching.clone());
                    let mut traffic = format!("event: ping\ndata: {matching}\n\n");
                    for id in 100..132 {
                        let unknown = json!({"jsonrpc":"2.0","id":id,"result":{"content":[]}});
                        traffic.push_str(&format!("data: {unknown}\n\n"));
                        traffic.push_str("data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n");
                    }
                    for _ in 0..32 {
                        traffic.push_str(&format!("data: {matching}\n\n"));
                    }
                    reply.body = traffic.into_bytes();
                    reply
                }
                _ => Reply::status("405 Method Not Allowed"),
            }
        }
    }).await;
    let mut fixture = HttpsFixture::new(&server.uri, CA_PEM).unwrap();
    let mut observed = fixture.observe_exchange();
    let mut close = fixture.observe_close();
    observed.resolving.release();
    let (_grants, cancel, task) = start_http(&server, fixture);
    reached(&mut observed.proxy_full).await;
    assert!(!task.is_finished());
    cancel.cancel();
    reached(&mut close.before.reached).await;
    assert!(!*close.joined.reached.borrow());
    close.before.release();
    reached(&mut close.joined.reached).await;
    assert!(!*close.done.borrow());
    assert!(!task.is_finished());
    close.joined.release();
    assert_eq!(
        tokio::time::timeout(WAIT, task)
            .await
            .unwrap()
            .unwrap()
            .err(),
        Some(McpFailure::Cancelled)
    );
    assert!(*close.done.borrow());
    // Do not release the service receiver to help cleanup. The actual proxy
    // was full, and the worker and service have both joined anyway.
    let ledger = server.requests();
    assert_eq!(ledger.len(), 4);
    assert_eq!(tool_posts(&ledger), 1);
    assert_eq!(ledger.iter().filter(|r| r.method == "GET").count(), 1);
    assert!(!ledger.iter().any(|r| r.method == "DELETE"));
}

fn start_http(
    server: &HttpsServer,
    fixture: HttpsFixture,
) -> (McpGrants, McpCancelSender, CallTask) {
    let runner =
        Arc::new(ManagedMcpRunner::new(None, Arc::new(NeverSpawn)).with_https_fixture(fixture));
    let mut grants = McpGrants::default();
    let approved = approve(&mut grants, &http_settings(server), "remote");
    let (cancel, call) = execution(approved, json!({}), WAIT + WAIT);
    (grants, cancel, start_call(&runner, call))
}

#[tokio::test]
async fn https_decoded_result_caps_are_independent_of_the_message_cap() {
    if !with_fixture_bearer("https_decoded_result_caps_are_independent_of_the_message_cap").await {
        return;
    }
    let limit = 983_040;
    let overhead = json!({"content":[],"structuredContent":{"value":""}})
        .to_string()
        .len();
    let deep = |containers| (0..containers - 2).fold(json!(0), |item, _| json!([item]));
    for (result, accepted) in [
        (
            json!({"content":[],"structuredContent":{"value":"x".repeat(limit - overhead)}}),
            true,
        ),
        (
            json!({"content":[],"structuredContent":{"value":"x".repeat(limit - overhead + 1)}}),
            false,
        ),
        (
            json!({"content":[],"structuredContent":{"value":deep(32)}}),
            true,
        ),
        (
            json!({"content":[],"structuredContent":{"value":deep(33)}}),
            false,
        ),
        (json!({"content":[],"isError":true}), false),
    ] {
        let server = HttpsServer::start(move |request| {
            let result = result.clone();
            async move {
                match request.rpc_method() {
                    Some("initialize") => initialize(&request, false),
                    Some("notifications/initialized") => Reply::status("202 Accepted"),
                    Some("tools/call") => Reply::json(request.respond(result)),
                    _ => Reply::status("405 Method Not Allowed"),
                }
            }
        })
        .await;
        let result = fetch(&server).await;
        if accepted {
            assert!(
                result.is_ok(),
                "a result at the exact decoded cap was rejected"
            );
        } else {
            assert_eq!(result.err(), Some(McpFailure::Failed));
        }
    }
}

#[tokio::test]
async fn https_redirect_is_not_followed() {
    if !with_fixture_bearer("https_redirect_is_not_followed").await {
        return;
    }
    let server = HttpsServer::start(|request| async move {
        let mut response = Reply::status("307 Temporary Redirect");
        response.headers.push(("Location", b"/redirected".to_vec()));
        assert!(request.path.starts_with('/'));
        response
    })
    .await;
    assert_eq!(fetch(&server).await, Err(McpFailure::Failed));
    let ledger = server.requests();
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].path, "/mcp");
}

#[tokio::test]
async fn https_without_bearer_name_refuses_before_any_request() {
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let uri = format!("https://{}/mcp", listener.local_addr().unwrap());
    let settings = settings(
        vec![json!({"label":"remote","transport":"http","url":uri})],
        &["issues.Read"],
    );
    let mut grants = McpGrants::default();
    let approved = approve(&mut grants, &settings, "remote");
    let runner = ManagedMcpRunner::new(None, Arc::new(NeverSpawn))
        .with_https_fixture(HttpsFixture::new(&uri, CA_PEM).unwrap());
    assert_eq!(runner.eligible(&approved), Err(McpFailure::AuthRequired));
    let (_cancel, call) = execution(approved, json!({}), WAIT);
    assert_eq!(
        runner.execute(call).await.err(),
        Some(McpFailure::AuthRequired)
    );
    runner.shutdown().await;
    let socket = listener.into_std().unwrap();
    assert_eq!(
        socket.accept().err().map(|error| error.kind()),
        Some(std::io::ErrorKind::WouldBlock),
        "a definition without a bearer name must not open a connection"
    );
}

const CHILD_URL: &str = "COMBINE_MCP_RUNNER_TEST_URL";
const CHILD_MODE: &str = "COMBINE_MCP_RUNNER_TEST_MODE";
const BEARER: &str = "BEARER_VALUE_mcp_runner";
const ARG: &str = "CALL_ARG_mcp_runner";
const PEER_ERROR: &str = "RAW_PEER_ERROR_mcp_runner";

#[tokio::test]
async fn mcp_credentials_child() {
    let Ok(uri) = std::env::var(CHILD_URL) else {
        return;
    };
    let mode = std::env::var(CHILD_MODE).unwrap();
    if mode == "stdio" {
        let mut grants = McpGrants::default();
        let approved = approve(&mut grants, &stdio_settings(["local".into()]), "local");
        let pipes = Arc::new(Pipes::new(Stdio::PeerError));
        let runner = ManagedMcpRunner::new(None, pipes.clone());
        let (_cancel, call) = execution(approved, json!({"value":ARG}), WAIT);
        let failure = runner
            .execute(call)
            .await
            .err()
            .expect("fixture must refuse this request");
        assert_eq!(failure.code(), "source_failed");
        assert_eq!(failure.summary(), "MCP source failed");
        assert_eq!(pipes.reaped.load(Ordering::SeqCst), 1);
        runner.shutdown().await;
        return;
    }
    let fixture = HttpsFixture::new(&uri, CA_PEM).unwrap();
    let runner = ManagedMcpRunner::new(None, Arc::new(NeverSpawn)).with_https_fixture(fixture);
    let mut grants = McpGrants::default();
    let host = settings(
        vec![json!({"label":"remote","transport":"http","url":uri,"bearer_env":"HOME"})],
        &["issues.Read"],
    );
    let approved = approve(&mut grants, &host, "remote");
    let eligible = runner.eligible(&approved);
    let (_cancel, call) = execution(approved, json!({"value":ARG}), WAIT);
    let failure = runner
        .execute(call)
        .await
        .err()
        .expect("fixture must refuse this request");
    if mode == "valid" {
        assert!(eligible.is_ok());
        assert_eq!(failure.code(), "source_failed");
        assert_eq!(failure.summary(), "MCP source failed");
    } else {
        assert_eq!(eligible.err(), Some(McpFailure::AuthRequired));
        assert_eq!(failure.code(), "auth_required");
        assert_eq!(failure.summary(), "MCP server authentication is required");
    }
    runner.shutdown().await;
}

#[tokio::test]
async fn transport_failures_do_not_expose_peer_payloads_args_or_auth() {
    let server = HttpsServer::start(|request| async move {
        match request.rpc_method() {
            Some("initialize") => initialize(&request, false),
            Some("notifications/initialized") => Reply::status("202 Accepted"),
            Some("tools/call") => Reply::json(json!({
                "jsonrpc":"2.0", "id":request.body["id"],
                "error":{"code":-32603,"message":PEER_ERROR,"data":{"raw":PEER_ERROR}}
            })),
            _ => Reply::status("405 Method Not Allowed"),
        }
    })
    .await;
    for (mode, home) in [
        ("missing", None),
        ("empty", Some("")),
        ("invalid", Some("invalid\nheader")),
        ("stdio", None),
        ("valid", Some(BEARER)),
    ] {
        let uri = server.uri.clone();
        let output = tokio::task::spawn_blocking(move || {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args(["--exact", "mcp_credentials_child", "--nocapture"])
                .env(CHILD_URL, uri)
                .env(CHILD_MODE, mode)
                .env("RUST_LOG", "trace")
                .env_remove("HOME");
            if let Some(home) = home {
                child.env("HOME", home);
            }
            child.output().unwrap()
        })
        .await
        .unwrap();
        let out = String::from_utf8_lossy(&output.stdout);
        let err = String::from_utf8_lossy(&output.stderr);
        for sentinel in [BEARER, ARG, PEER_ERROR, &server.uri] {
            assert!(
                !out.contains(sentinel) && !err.contains(sentinel),
                "private data in diagnostics"
            );
        }
        assert!(
            output.status.success(),
            "{mode} credential subprocess failed: {err}"
        );
        assert!(
            out.contains("1 passed"),
            "credential child test did not execute"
        );
        let ledger = server.requests();
        if mode == "valid" {
            assert_eq!(ledger.len(), 3);
            let sent = ledger
                .iter()
                .find(|r| r.rpc_method() == Some("tools/call"))
                .unwrap();
            assert!(
                sent.body["params"]["arguments"]["value"] == ARG,
                "argument did not reach fixture"
            );
            assert!(
                sent.headers
                    .get("authorization")
                    .is_some_and(|header| header == &format!("Bearer {BEARER}")),
                "exact approved HOME credential did not reach fixture"
            );
        } else {
            assert!(ledger.is_empty(), "{mode} credential started network I/O");
        }
    }
}

#[derive(Clone, Copy)]
enum Stdio {
    Normal,
    ExactLine,
    InitOversize,
    ToolOversize,
    NoId,
    Silent,
    Late,
    PeerError,
}

struct Pipes {
    mode: Stdio,
    starts: AtomicUsize,
    tools: Arc<Mutex<Vec<(usize, String)>>>,
    hold: Option<PipeHold>,
    closing: Arc<AtomicUsize>,
    reaped: Arc<AtomicUsize>,
    pause: Arc<(Mutex<bool>, Condvar)>,
}

impl Pipes {
    fn new(mode: Stdio) -> Self {
        Self {
            mode,
            starts: AtomicUsize::new(0),
            tools: Arc::new(Mutex::new(Vec::new())),
            hold: None,
            closing: Arc::new(AtomicUsize::new(0)),
            reaped: Arc::new(AtomicUsize::new(0)),
            pause: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    fn hold_owner(&mut self) -> (watch::Receiver<bool>, watch::Sender<bool>) {
        let (arrived, started) = watch::channel(false);
        let (release, wait) = watch::channel(false);
        self.hold = Some(PipeHold { arrived, wait });
        (started, release)
    }
}

#[derive(Clone)]
struct PipeHold {
    arrived: watch::Sender<bool>,
    wait: watch::Receiver<bool>,
}

impl McpProcessSpawner for Pipes {
    fn spawn(&self, _: McpProcessLaunch<'_>) -> Result<McpProcess, McpSpawnFailure> {
        let (child_in, stdin) = std::io::pipe().unwrap();
        let (stdout, child_out) = std::io::pipe().unwrap();
        let input = Receiver::from_owned_fd(child_in.into()).unwrap();
        let output = Sender::from_owned_fd(child_out.into()).unwrap();
        let id = self.starts.fetch_add(1, Ordering::SeqCst);
        let mode = if id == 0 { self.mode } else { Stdio::Normal };
        let hold = (id == 0).then(|| self.hold.clone()).flatten();
        let task = tokio::spawn(serve_pipe(
            input,
            output,
            mode,
            id,
            Arc::clone(&self.tools),
            hold,
        ));
        Ok(McpProcess {
            stdin: stdin.into(),
            stdout: stdout.into(),
            group: Box::new(PipeGroup {
                task,
                closing: Arc::clone(&self.closing),
                reaped: Arc::clone(&self.reaped),
                pause: Arc::clone(&self.pause),
            }),
        })
    }
}

struct PipeGroup {
    task: tokio::task::JoinHandle<()>,
    closing: Arc<AtomicUsize>,
    reaped: Arc<AtomicUsize>,
    pause: Arc<(Mutex<bool>, Condvar)>,
}

impl McpProcessGroup for PipeGroup {
    fn has_exited(&mut self) -> bool {
        self.task.is_finished()
    }

    fn kill_and_reap(mut self: Box<Self>) {
        self.closing.fetch_add(1, Ordering::SeqCst);
        self.task.abort();
        let _ = tokio::runtime::Handle::current().block_on(&mut self.task);
        let (pause, changed) = &*self.pause;
        let _guard = changed
            .wait_timeout_while(pause.lock().unwrap(), WAIT, |paused| *paused)
            .unwrap();
        self.reaped.fetch_add(1, Ordering::SeqCst);
    }
}

async fn serve_pipe(
    input: Receiver,
    mut output: Sender,
    mode: Stdio,
    id: usize,
    ledger: Arc<Mutex<Vec<(usize, String)>>>,
    mut hold: Option<PipeHold>,
) {
    let mut lines = BufReader::new(input).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let request: Value = serde_json::from_str(&line).unwrap();
        let (result, size) = match request["method"].as_str() {
            Some("initialize") => (
                json!({
                    "protocolVersion":request["params"]["protocolVersion"],
                    "capabilities":{"tools":{}},
                    "serverInfo":{"name":"pipe-fixture","version":"1"}
                }),
                matches!(mode, Stdio::InitOversize).then_some(1_048_577),
            ),
            Some("notifications/initialized") => continue,
            Some("tools/call") => {
                let tool = request["params"]["name"].as_str().unwrap();
                assert!(matches!(tool, "issues.Read" | "issues.Other"));
                ledger.lock().unwrap().push((id, tool.to_owned()));
                if let Some(mut hold) = hold.take() {
                    hold.arrived.send_replace(true);
                    let _ = hold.wait.wait_for(|release| *release).await;
                }
                match mode {
                    Stdio::PeerError => {
                        assert!(request["params"]["arguments"]["value"] == ARG);
                        let raw = json!({
                            "jsonrpc":"2.0", "id":request["id"],
                            "error":{"code":-32603,"message":PEER_ERROR}
                        });
                        let _ = output.write_all(format!("{raw}\n").as_bytes()).await;
                        continue;
                    }
                    Stdio::Silent => continue,
                    Stdio::Late => tokio::time::sleep(Duration::from_secs(1)).await,
                    Stdio::NoId => {
                        let _ = output.write_all(&vec![b'x'; 1_048_577]).await;
                        let _ = output.write_all(b"\n").await;
                        continue;
                    }
                    _ => {}
                }
                let size = match mode {
                    Stdio::ExactLine => Some(1_048_576),
                    Stdio::ToolOversize => Some(1_048_577),
                    _ => None,
                };
                (
                    json!({"content":[],"structuredContent":{"identity":id}}),
                    size,
                )
            }
            method => panic!("unexpected stdio fixture method {method:?}"),
        };
        let mut frame = json!({"jsonrpc":"2.0","id":request["id"],"result":result})
            .to_string()
            .into_bytes();
        if let Some(size) = size {
            // JSON whitespace outside the object counts against the actual framed line.
            frame.resize(size - 1, b' ');
        }
        frame.push(b'\n');
        if output.write_all(&frame).await.is_err() {
            return;
        }
    }
}

fn stdio_settings(labels: impl IntoIterator<Item = String>) -> HostSettings {
    stdio_tools(labels, &["issues.Read"])
}

fn stdio_tools(labels: impl IntoIterator<Item = String>, tools: &[&str]) -> HostSettings {
    settings(
        labels
            .into_iter()
            .map(|label| {
                json!({
                    "label":label,"transport":"stdio","program":"/test/stdio","cwd":"/test"
                })
            })
            .collect(),
        tools,
    )
}

async fn reached(observed: &mut watch::Receiver<bool>) {
    tokio::time::timeout(WAIT, observed.wait_for(|reached| *reached))
        .await
        .expect("fixture checkpoint did not arrive")
        .unwrap();
}

#[tokio::test]
async fn stdio_unsent_expiry_cancellation_and_revoke_do_not_retire_the_owner() {
    let labels = || ["local".to_owned()];
    let both = stdio_tools(labels(), &["issues.Read", "issues.Other"]);
    let only_read = stdio_tools(labels(), &["issues.Read"]);
    for reason in [
        McpFailure::Timeout,
        McpFailure::Cancelled,
        McpFailure::NotApproved,
    ] {
        let mut grants = McpGrants::default();
        let read = approve(&mut grants, &both, "local");
        let other = ApprovedMcp::new(
            grants
                .get(&McpTool::new("local", "issues.Other").unwrap())
                .unwrap(),
        );
        let mut pipes = Pipes::new(Stdio::Normal);
        let (mut started, release) = pipes.hold_owner();
        let pipes = Arc::new(pipes);
        let runner = Arc::new(ManagedMcpRunner::new(None, pipes.clone()));
        let mut queue = runner.observe_stdio_queue();
        let (_keep_active, active) = execution(read.clone(), json!({}), WAIT);
        let active = start_call(&runner, active);
        reached(&mut started).await;
        let budget = if reason == McpFailure::Timeout {
            Duration::from_millis(650)
        } else {
            WAIT
        };
        let (cancel, unsent) = execution(other, json!({}), budget);
        let unsent = start_call(&runner, unsent);
        tokio::time::timeout(WAIT, queue.wait_for(|n| *n == 1))
            .await
            .unwrap()
            .unwrap();
        match reason {
            McpFailure::Cancelled => cancel.cancel(),
            McpFailure::NotApproved => grants.publish(&only_read, || {}),
            McpFailure::Timeout => {}
            _ => unreachable!(),
        }
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), unsent)
                .await
                .expect("unsent work waited for the active owner")
                .unwrap()
                .err(),
            Some(reason)
        );
        assert!(!active.is_finished());
        assert_eq!(pipes.closing.load(Ordering::SeqCst), 0);
        release.send_replace(true);
        assert_eq!(
            active.await.unwrap().unwrap().value["structuredContent"]["identity"],
            0
        );
        let (_cancel, next) = execution(read, json!({}), WAIT);
        assert_eq!(
            runner.execute(next).await.unwrap().value["structuredContent"]["identity"],
            0
        );
        assert_eq!(pipes.starts.load(Ordering::SeqCst), 1);
        assert_eq!(
            *pipes.tools.lock().unwrap(),
            [(0, "issues.Read".into()), (0, "issues.Read".into())]
        );
        runner.shutdown().await;
    }
}

#[tokio::test]
async fn stdio_revoked_owner_joins_once_before_unrelated_unsent_work_can_restart() {
    let labels = || ["local".to_owned()];
    let mut grants = McpGrants::default();
    let read = approve(
        &mut grants,
        &stdio_tools(labels(), &["issues.Read", "issues.Other"]),
        "local",
    );
    let other = ApprovedMcp::new(
        grants
            .get(&McpTool::new("local", "issues.Other").unwrap())
            .unwrap(),
    );
    let mut pipes = Pipes::new(Stdio::Normal);
    let (mut started, _hold) = pipes.hold_owner();
    let pipes = Arc::new(pipes);
    let runner = Arc::new(ManagedMcpRunner::new(None, pipes.clone()));
    let mut queue = runner.observe_stdio_queue();
    let (_cancel, active) = execution(read, json!({}), WAIT);
    let active = start_call(&runner, active);
    reached(&mut started).await;
    let (_cancel, unsent) = execution(other, json!({}), WAIT);
    let unsent = start_call(&runner, unsent);
    tokio::time::timeout(WAIT, queue.wait_for(|n| *n == 1))
        .await
        .unwrap()
        .unwrap();
    *pipes.pause.0.lock().unwrap() = true;
    grants.publish(&stdio_tools(labels(), &["issues.Other"]), || {});
    tokio::time::timeout(WAIT, async {
        while pipes.closing.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!active.is_finished() && !unsent.is_finished());
    assert_eq!(pipes.starts.load(Ordering::SeqCst), 1);
    assert_eq!(pipes.reaped.load(Ordering::SeqCst), 0);
    *pipes.pause.0.lock().unwrap() = false;
    pipes.pause.1.notify_all();
    assert_eq!(active.await.unwrap().err(), Some(McpFailure::NotApproved));
    assert_eq!(
        unsent.await.unwrap().unwrap().value["structuredContent"]["identity"],
        1
    );
    assert_eq!(pipes.reaped.load(Ordering::SeqCst), 1);
    assert_eq!(
        *pipes.tools.lock().unwrap(),
        [(0, "issues.Read".into()), (1, "issues.Other".into())]
    );
    runner.shutdown().await;
}

type CallTask = tokio::task::JoinHandle<Result<combined::ports::McpResult, McpFailure>>;

fn start_call(runner: &Arc<ManagedMcpRunner>, call: McpExecution) -> CallTask {
    let runner = Arc::clone(runner);
    tokio::spawn(async move { runner.execute(call).await })
}

#[tokio::test]
async fn stdio_caps_timeout_and_replace_group() {
    let host = stdio_settings(["local".to_string()]);
    let mut grants = McpGrants::default();
    let approved = approve(&mut grants, &host, "local");
    let pipes = Arc::new(Pipes::new(Stdio::ExactLine));
    let runner = ManagedMcpRunner::new(None, pipes.clone());
    let (_cancel, call) = execution(approved.clone(), json!({}), WAIT);
    assert_eq!(
        runner.execute(call).await.unwrap().value["structuredContent"]["identity"],
        0
    );
    runner.shutdown().await;

    for mode in [
        Stdio::InitOversize,
        Stdio::ToolOversize,
        Stdio::NoId,
        Stdio::Silent,
        Stdio::Late,
    ] {
        let pipes = Arc::new(Pipes::new(mode));
        let runner = ManagedMcpRunner::new(None, pipes.clone());
        let (_cancel, call) = execution(approved.clone(), json!({}), Duration::from_millis(450));
        // The runner counts the timeout from when it receives the call, no earlier than this.
        let deadline = Instant::now() + Duration::from_millis(450);
        assert_eq!(runner.execute(call).await.err(), Some(McpFailure::Timeout));
        assert!(Instant::now() >= deadline, "public timeout arrived early");
        assert_eq!(pipes.reaped.load(Ordering::SeqCst), 1);
        let (_cancel, next) = execution(approved.clone(), json!({}), WAIT);
        assert_eq!(
            runner.execute(next).await.unwrap().value["structuredContent"]["identity"],
            1
        );
        runner.shutdown().await;
        assert_eq!(pipes.reaped.load(Ordering::SeqCst), 2);
    }
}

#[tokio::test]
async fn stdio_timeout_fails_work_bound_to_old_session_without_replay() {
    let mut grants = McpGrants::default();
    let approved = approve(&mut grants, &stdio_settings(["local".into()]), "local");
    let pipes = Arc::new(Pipes::new(Stdio::Silent));
    let runner = Arc::new(ManagedMcpRunner::new(None, pipes.clone()));
    let (_cancel_first, first) = execution(
        approved.clone(),
        json!({"key":1}),
        Duration::from_millis(500),
    );
    let first = tokio::spawn({
        let runner = Arc::clone(&runner);
        async move { runner.execute(first).await }
    });
    tokio::time::timeout(WAIT, async {
        while pipes.starts.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let (_cancel_second, second) = execution(approved.clone(), json!({"key":2}), WAIT);
    assert_eq!(
        runner.execute(second).await.err(),
        Some(McpFailure::Timeout)
    );
    assert_eq!(first.await.unwrap().err(), Some(McpFailure::Timeout));
    assert_eq!(pipes.starts.load(Ordering::SeqCst), 1);
    assert_eq!(pipes.reaped.load(Ordering::SeqCst), 1);
    let (_cancel_next, next) = execution(approved, json!({"key":2}), WAIT);
    assert_eq!(
        runner.execute(next).await.unwrap().value["structuredContent"]["identity"],
        1
    );
    runner.shutdown().await;
}

#[tokio::test]
async fn stdio_caps_live_plus_retiring_sessions_at_sixteen() {
    let original = stdio_settings((0..16).map(|i| format!("host-{i}")));
    let replacement = stdio_settings((1..17).map(|i| format!("host-{i}")));
    let mut grants = McpGrants::default();
    grants.publish(&original, || {});
    let pipes = Arc::new(Pipes::new(Stdio::Normal));
    let runner = Arc::new(ManagedMcpRunner::new(None, pipes.clone()));
    for i in 0..16 {
        let approved = approve(&mut grants, &original, &format!("host-{i}"));
        let (_cancel, call) = execution(approved, json!({}), WAIT);
        runner.execute(call).await.unwrap();
    }
    *pipes.pause.0.lock().unwrap() = true;
    let retire = tokio::spawn({
        let runner = Arc::clone(&runner);
        let hash = original
            .mcp()
            .server("host-0")
            .unwrap()
            .definition_hash
            .clone();
        async move { runner.retire("host-0", &hash).await }
    });
    tokio::time::timeout(WAIT, async {
        while pipes.closing.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let approved = approve(&mut grants, &replacement, "host-16");
    let (_cancel, call) = execution(approved.clone(), json!({}), WAIT);
    assert_eq!(runner.execute(call).await.err(), Some(McpFailure::Failed));
    assert_eq!(pipes.starts.load(Ordering::SeqCst), 16);
    *pipes.pause.0.lock().unwrap() = false;
    pipes.pause.1.notify_all();
    retire.await.unwrap();
    let (_cancel, call) = execution(approved, json!({}), WAIT);
    assert_eq!(
        runner.execute(call).await.unwrap().value["structuredContent"]["identity"],
        16
    );
    runner.shutdown().await;
}

#[tokio::test]
async fn stdio_reaps_healthy_session_at_ten_seconds_idle() {
    let mut grants = McpGrants::default();
    let approved = approve(&mut grants, &stdio_settings(["local".into()]), "local");
    let pipes = Arc::new(Pipes::new(Stdio::Normal));
    let runner = ManagedMcpRunner::new(None, pipes.clone());
    // The session idles from its last answer, so no earlier than just before that call.
    let mut idle_from = Instant::now();
    for _ in 0..2 {
        idle_from = Instant::now();
        let (_cancel, call) = execution(approved.clone(), json!({}), WAIT);
        assert_eq!(
            runner.execute(call).await.unwrap().value["structuredContent"]["identity"],
            0
        );
    }
    *pipes.pause.0.lock().unwrap() = true;
    tokio::time::timeout(Duration::from_secs(14), async {
        while pipes.closing.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap();
    assert!(idle_from.elapsed() >= Duration::from_secs(10));
    assert_eq!(pipes.starts.load(Ordering::SeqCst), 1);

    // The label is taken until the old group is gone, and a bare call for it is refused. The
    // broker reserves the label first, and waits for this signal while it can't.
    let mut changed = runner.stdio_readiness().unwrap();
    assert!(runner.reserve_stdio(approved.server()).is_none());
    let (_cancel, call) = execution(approved.clone(), json!({}), WAIT);
    assert_eq!(runner.execute(call).await.err(), Some(McpFailure::Failed));
    *pipes.pause.0.lock().unwrap() = false;
    pipes.pause.1.notify_all();
    tokio::time::timeout(WAIT, async {
        while runner.reserve_stdio(approved.server()).is_none() {
            changed.changed().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(pipes.reaped.load(Ordering::SeqCst), 1);
    let (_cancel, call) = execution(approved, json!({}), WAIT);
    let next = runner.execute(call).await.unwrap();
    assert_eq!(next.value["structuredContent"]["identity"], 1);
    assert_eq!(pipes.starts.load(Ordering::SeqCst), 2);
    runner.shutdown().await;
}

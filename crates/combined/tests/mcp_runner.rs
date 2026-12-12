#![cfg(feature = "test-support")]

#[path = "daemon_support/mcp_https.rs"]
mod mcp_https;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use combined::adapters::sources::{HttpsFixture, ManagedMcpRunner};
use combined::model::{parse_host_settings, HostSettings};
use combined::ports::{
    ApprovedMcp, McpArguments, McpCancel, McpCancelSender, McpExecution, McpFailure, McpGrants,
    McpProcess, McpProcessGroup, McpProcessLaunch, McpProcessSpawner, McpRunner, McpSpawnFailure,
    McpTool,
};
use mcp_https::{HttpsServer, Reply, Request, CA_PEM};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe::{Receiver, Sender};
use tokio::sync::watch;

const WAIT: Duration = Duration::from_secs(4);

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

fn http_settings(server: &HttpsServer, bearer: Option<&str>) -> HostSettings {
    let mut definition = json!({"label":"remote","transport":"http","url":server.uri});
    if let Some(bearer) = bearer {
        definition["bearer_env"] = json!(bearer);
    }
    settings(vec![definition], &["issues.Read"])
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
    let entered_at = Instant::now();
    (
        cancel,
        McpExecution {
            approved,
            arguments: McpArguments::new(args).unwrap(),
            entered_at,
            deadline: entered_at + duration,
            cancel: cancelled,
        },
    )
}

#[tokio::test]
async fn https_status_uses_headers_without_replay() {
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
                assert!(tool_posts(&ledger) <= 1);
                assert!(!ledger.iter().any(|r| r.method == "DELETE"));
            }
        }
    }
}

fn initialize(request: &Request, session: bool) -> Reply {
    let result = Reply::json(request.initialize());
    if session {
        result.session()
    } else {
        result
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
    let approved = approve(&mut grants, &http_settings(server, None), "remote");
    let (_cancel, call) = execution(approved, json!({}), WAIT);
    let result = runner.execute(call).await.map(|result| result.value);
    runner.shutdown().await;
    result
}

#[tokio::test]
async fn one_tool_send_and_joined_startup_cancel() {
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
    let approved = approve(&mut grants, &http_settings(&server, None), "remote");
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
    let approved = approve(&mut grants, &http_settings(&server, None), "remote");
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
        (ReplyPath::OptionalGetEof, true),
    ] {
        let (tool, get) = watch::channel(None);
        let server = HttpsServer::start(move |request| {
            let tool = tool.clone();
            let mut get = get.clone();
            async move {
                match request.rpc_method() {
                    Some("initialize") => initialize(&request, true),
                    Some("notifications/initialized") => Reply::status("202 Accepted"),
                    Some("tools/call") => {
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
                    _ if request.method == "GET" => match path {
                        ReplyPath::AcceptedGet { size } => {
                            let reply = get
                                .wait_for(Option::is_some)
                                .await
                                .unwrap()
                                .clone()
                                .unwrap();
                            pad_sse(Reply::sse(reply), size)
                        }
                        ReplyPath::AcceptedEof | ReplyPath::OptionalGetEof => {
                            let mut reply = Reply::status("200 OK");
                            reply.content_type = "text/event-stream";
                            reply
                        }
                        _ => Reply::status("405 Method Not Allowed"),
                    },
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
        assert!(ledger.iter().filter(|r| r.method == "GET").count() <= 1);
        assert_eq!(
            ledger.iter().filter(|r| r.method == "DELETE").count(),
            usize::from(expected)
        );
    }
}

#[tokio::test]
async fn https_decoded_result_caps_are_independent_of_the_message_cap() {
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
    closing: Arc<AtomicUsize>,
    reaped: Arc<AtomicUsize>,
    pause: Arc<(Mutex<bool>, Condvar)>,
}

impl Pipes {
    fn new(mode: Stdio) -> Self {
        Self {
            mode,
            starts: AtomicUsize::new(0),
            closing: Arc::new(AtomicUsize::new(0)),
            reaped: Arc::new(AtomicUsize::new(0)),
            pause: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }
}

impl McpProcessSpawner for Pipes {
    fn spawn(&self, _: McpProcessLaunch<'_>) -> Result<McpProcess, McpSpawnFailure> {
        let (child_in, stdin) = std::io::pipe().unwrap();
        let (stdout, child_out) = std::io::pipe().unwrap();
        let input = Receiver::from_owned_fd(child_in.into()).unwrap();
        let output = Sender::from_owned_fd(child_out.into()).unwrap();
        let id = self.starts.fetch_add(1, Ordering::SeqCst);
        let mode = if id == 0 { self.mode } else { Stdio::Normal };
        let task = tokio::spawn(serve_pipe(input, output, mode, id));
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

async fn serve_pipe(input: Receiver, mut output: Sender, mode: Stdio, id: usize) {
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
                assert_eq!(request["params"]["name"], "issues.Read");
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
    settings(
        labels
            .into_iter()
            .map(|label| {
                json!({
                    "label":label,"transport":"stdio","program":"/test/stdio","cwd":"/test"
                })
            })
            .collect(),
        &["issues.Read"],
    )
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
        let deadline = call.deadline;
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
    for _ in 0..2 {
        let (_cancel, call) = execution(approved.clone(), json!({}), WAIT);
        assert_eq!(
            runner.execute(call).await.unwrap().value["structuredContent"]["identity"],
            0
        );
    }
    let idle_from = Instant::now();
    tokio::time::timeout(Duration::from_secs(14), async {
        while pipes.reaped.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap();
    assert!(idle_from.elapsed() >= Duration::from_millis(9_900));
    assert_eq!(pipes.starts.load(Ordering::SeqCst), 1);
    let (_cancel, call) = execution(approved, json!({}), WAIT);
    assert_eq!(
        runner.execute(call).await.unwrap().value["structuredContent"]["identity"],
        1
    );
    runner.shutdown().await;
}

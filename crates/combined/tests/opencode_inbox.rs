#![cfg(feature = "test-support")]
//! The OpenCode inbox adapter against a stand-in service: this process listens on a loopback
//! port and writes the service file into a scratch folder. No test reads a real agent's folder
//! or dials a real agent's service.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::McpCaller;
use combined::adapters::inbox::AgentInboxes;
use combined::model::{AgentSession, InboxTarget};
use combined::ports::{AgentInbox, InboxOutcome, NoInbox, SessionFacts};
use combined::testing::{FakeConfig, ShortTempDir, WireClient, ANSWER_WAIT};
use daemon_support::{
    combined_command, wait_until, work_dir, write_daemon_config, DaemonPaths, DaemonProcess,
};
use mcp_era::Era;
use mcp_support::{cwd_caller, tool_result, wire_options, McpWire};
use panel_support::{PanelServer, PanelServerConfig};
use serde_json::{json, Value};

/// Far longer than the adapter's own limits of 3 and 10 s, so only a hang passes it.
const HUNG: Duration = Duration::from_secs(30);

const SESSION: &str = "ses_OC-377";
const TITLE: &str = "Fix the build";
const PASSWORD: &str = "SENTINEL-377-password";
/// `opencode:` and `PASSWORD`, in Base64.
const AUTHORIZATION: &str = "Basic b3BlbmNvZGU6U0VOVElORUwtMzc3LXBhc3N3b3Jk";

/// A broken service file: what it is, and what puts it there.
type Case<'a> = (&'a str, Box<dyn Fn() + 'a>);

/// What the stand-in does once it has read a request.
#[derive(Clone)]
enum Answer {
    Send(Vec<u8>),
    /// Closes without a byte.
    Hang,
    /// Reads and keeps the connection open, saying nothing.
    Silent,
}

fn reply(status: &str, headers: &str, body: &str) -> Answer {
    Answer::Send(format!("HTTP/1.1 {status}\r\n{headers}\r\n{body}").into_bytes())
}

fn sized(status: &str, body: &str) -> Answer {
    let length = format!("Content-Length: {}\r\n", body.len());
    reply(status, &length, body)
}

fn session_body(title: &str) -> String {
    json!({"data": {"id": SESSION, "title": title}}).to_string()
}

#[derive(Clone)]
struct Request {
    /// The request line and headers.
    head: Vec<String>,
    body: String,
}

impl Request {
    fn line(&self) -> &str {
        &self.head[0]
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.head.iter().find_map(|line| {
            line.split_once(": ")
                .filter(|(found, _)| found.eq_ignore_ascii_case(name))
                .map(|(_, value)| value)
        })
    }
}

struct Script {
    get: Answer,
    post: Answer,
    requests: Vec<Request>,
    /// The connections left unanswered.
    held: Vec<TcpStream>,
}

/// A service on a loopback port, answering as scripted.
#[derive(Clone)]
struct Service {
    address: String,
    script: Arc<Mutex<Script>>,
}

impl Service {
    fn start() -> Service {
        Service::listen("127.0.0.1:0")
    }

    fn listen(at: &str) -> Service {
        let listener = TcpListener::bind(at).unwrap();
        let service = Service {
            address: listener.local_addr().unwrap().to_string(),
            script: Arc::new(Mutex::new(Script {
                get: sized("200 OK", &session_body(TITLE)),
                post: sized("200 OK", "{}"),
                requests: Vec::new(),
                held: Vec::new(),
            })),
        };
        let script = Arc::clone(&service.script);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let script = Arc::clone(&script);
                thread::spawn(move || serve(stream.unwrap(), &script));
            }
        });
        service
    }

    fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    fn port(&self) -> &str {
        self.address.rsplit_once(':').unwrap().1
    }

    fn on_get(&self, answer: Answer) {
        self.script.lock().unwrap().get = answer;
    }

    fn on_post(&self, answer: Answer) {
        self.script.lock().unwrap().post = answer;
    }

    fn requests(&self) -> Vec<Request> {
        self.script.lock().unwrap().requests.clone()
    }

    fn posts(&self) -> usize {
        let requests = self.requests();
        requests
            .iter()
            .filter(|request| request.line().starts_with("POST "))
            .count()
    }
}

/// Reads one whole request, records it and answers.
fn serve(stream: TcpStream, script: &Mutex<Script>) {
    let mut reader = BufReader::new(stream);
    let mut head = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        match line.trim_end() {
            "" => break,
            line => head.push(line.to_owned()),
        }
    }
    let mut request = Request {
        head,
        body: String::new(),
    };
    let length = request
        .header("content-length")
        .map_or(0, |length| length.parse().unwrap());
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    request.body = String::from_utf8(body).unwrap();

    let mut stream = reader.into_inner();
    let answer = {
        let mut script = script.lock().unwrap();
        let answer = match request.line().starts_with("POST ") {
            true => script.post.clone(),
            false => script.get.clone(),
        };
        script.requests.push(request);
        answer
    };
    match answer {
        // The client may stop reading a reply it refuses.
        Answer::Send(bytes) => drop(stream.write_all(&bytes)),
        Answer::Hang => {}
        Answer::Silent => {
            script
                .lock()
                .unwrap()
                .held
                .push(stream.try_clone().unwrap());
            return;
        }
    }
    let _ = stream.shutdown(Shutdown::Write);
}

/// A service and the scratch state folder whose file names it.
struct StandIn {
    dir: ShortTempDir,
    service: Service,
}

impl StandIn {
    fn new() -> StandIn {
        let stand_in = StandIn {
            dir: ShortTempDir::new(),
            service: Service::start(),
        };
        fs::create_dir_all(stand_in.dir.path().join("state/opencode")).unwrap();
        stand_in.write_url(&stand_in.service.url());
        stand_in
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("state/opencode/service.json")
    }

    fn file(url: &str, password: &str) -> String {
        json!({"version": "2.5.1", "url": url, "pid": 1, "password": password}).to_string()
    }

    fn write(&self, contents: &str) {
        write_private(&self.path(), contents);
    }

    fn write_url(&self, url: &str) {
        self.write(&StandIn::file(url, PASSWORD));
    }

    fn inboxes(&self) -> AgentInboxes {
        AgentInboxes::new(
            self.dir.path().join("claude"),
            self.dir.path().join("state"),
        )
    }
}

fn write_private(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn target() -> InboxTarget {
    InboxTarget {
        session: AgentSession::OpenCode {
            session: SESSION.to_owned(),
        },
        foreground: None,
    }
}

fn titled() -> SessionFacts {
    SessionFacts {
        title: Some(TITLE.to_owned()),
    }
}

fn queued() -> InboxOutcome {
    InboxOutcome::Queued {
        title: Some(TITLE.to_owned()),
    }
}

/// Both halves answer `why`.
async fn assert_refused(inboxes: &AgentInboxes, why: NoInbox, case: &str) {
    assert_eq!(inboxes.check(&target()).await, Err(why), "check: {case}");
    assert_eq!(
        inboxes.deliver(&target(), "hello").await,
        InboxOutcome::NotDelivered(why),
        "deliver: {case}"
    );
}

#[tokio::test]
async fn queues_once() {
    let stand_in = StandIn::new();
    let service = &stand_in.service;
    let inboxes = stand_in.inboxes();
    assert_eq!(inboxes.check(&target()).await, Ok(titled()));
    assert_eq!(service.requests().len(), 1);

    let text = "[combine events] 1 event\n\"quoted\" \u{7}";
    assert_eq!(inboxes.deliver(&target(), text).await, queued());

    let requests = service.requests();
    let lines: Vec<&str> = requests.iter().map(Request::line).collect();
    let get = format!("GET /api/session/{SESSION} HTTP/1.1");
    let post = format!("POST /api/session/{SESSION}/prompt HTTP/1.1");
    assert_eq!(lines, [get.as_str(), get.as_str(), post.as_str()]);
    for request in &requests {
        assert_eq!(request.header("authorization"), Some(AUTHORIZATION));
        assert_eq!(request.header("host"), Some(service.address.as_str()));
        assert_eq!(request.header("connection"), Some("close"));
    }
    let posted = &requests[2];
    assert_eq!(posted.header("content-type"), Some("application/json"));
    let expected = format!(
        "{{\"text\":{},\"metadata\":{{\"source\":\"combine\"}}}}",
        Value::from(text)
    );
    assert_eq!(posted.body, expected);

    service.on_post(reply("204 No Content", "", ""));
    assert_eq!(inboxes.deliver(&target(), text).await, queued());
    assert_eq!(service.posts(), 2);
}

#[tokio::test]
async fn reads_every_framing_within_its_limits() {
    let stand_in = StandIn::new();
    let service = &stand_in.service;
    let inboxes = stand_in.inboxes();
    let body = session_body(TITLE);
    let (first, rest) = body.split_at(5);
    let chunked = format!(
        "{:x};ext=1\r\n{first}\r\n{:X}\r\n{rest}\r\n0\r\n\r\n",
        first.len(),
        rest.len()
    );
    let chunked_head = "Transfer-Encoding: chunked\r\n";
    let padded = |length: usize| format!("{body}{}", " ".repeat(length - body.len()));
    let header = |length: usize| format!("X-Pad: {}\r\n", "x".repeat(length));
    // With the status line and the blank line, a head of exactly 16 KiB.
    let fill = 16 * 1024 - "HTTP/1.1 200 OK\r\nX-Pad: \r\n\r\n".len();

    for (case, answer) in [
        ("chunked", reply("200 OK", chunked_head, &chunked)),
        ("to the end", reply("200 OK", "", &body)),
        ("a 1 MiB body", sized("200 OK", &padded(1 << 20))),
        ("a 16 KiB head", reply("200 OK", &header(fill), &body)),
    ] {
        service.on_get(answer);
        assert_eq!(inboxes.check(&target()).await, Ok(titled()), "{case}");
    }

    let over = padded((1 << 20) + 1);
    let one_chunk = format!("{:x}\r\n{over}\r\n0\r\n\r\n", over.len());
    for (case, answer) in [
        ("a body over 1 MiB", sized("200 OK", &over)),
        ("an unsized one", reply("200 OK", "", &over)),
        (
            "a chunk over 1 MiB",
            reply("200 OK", chunked_head, &one_chunk),
        ),
        (
            "a huge chunk size",
            reply("200 OK", chunked_head, "ffffffffffffffff\r\n"),
        ),
        (
            "a head over 16 KiB",
            reply("200 OK", &header(fill + 1), &body),
        ),
        (
            "a body cut short",
            reply("200 OK", "Content-Length: 999\r\n", &body),
        ),
        (
            "chunks cut short",
            reply("200 OK", chunked_head, "5\r\n{\"d"),
        ),
        ("not HTTP", Answer::Send(b"nonsense\r\n\r\n".to_vec())),
        ("no answer", Answer::Hang),
        ("not JSON", sized("200 OK", "{")),
        ("another shape", sized("200 OK", "{}")),
    ] {
        service.on_get(answer);
        assert_refused(&inboxes, NoInbox::Unproven("reply"), case).await;
    }
    assert_eq!(service.posts(), 0);
}

#[tokio::test]
async fn bad_service_files() {
    let stand_in = StandIn::new();
    let inboxes = stand_in.inboxes();
    let path = stand_in.path();
    let good = StandIn::file(&stand_in.service.url(), PASSWORD);
    let elsewhere = stand_in.dir.path().join("elsewhere.json");
    write_private(&elsewhere, &good);
    let why = NoInbox::Unavailable("service_file");
    let padded = |length: usize| format!("{good}{}", " ".repeat(length - good.len()));
    let mode = |mode: u32| {
        stand_in.write(&good);
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    };

    stand_in.write(&padded(64 * 1024));
    assert_eq!(
        inboxes.check(&target()).await,
        Ok(titled()),
        "64 KiB is allowed"
    );
    mode(0o400);
    assert_eq!(inboxes.check(&target()).await, Ok(titled()), "0400 is");
    let asked = stand_in.service.requests().len();

    let cases: [Case; 12] = [
        ("missing", Box::new(|| {})),
        (
            "a symlink",
            Box::new(|| std::os::unix::fs::symlink(&elsewhere, &path).unwrap()),
        ),
        ("group may read", Box::new(|| mode(0o640))),
        ("group may write", Box::new(|| mode(0o620))),
        ("group may run", Box::new(|| mode(0o610))),
        ("others may read", Box::new(|| mode(0o604))),
        ("others may write", Box::new(|| mode(0o602))),
        (
            "over 64 KiB",
            Box::new(|| stand_in.write(&padded(64 * 1024 + 1))),
        ),
        ("a folder", Box::new(|| fs::create_dir(&path).unwrap())),
        (
            "a pipe",
            Box::new(|| {
                let made = Command::new("/usr/bin/mkfifo")
                    .args(["-m", "600"])
                    .arg(&path)
                    .status();
                assert!(made.unwrap().success());
            }),
        ),
        ("not JSON", Box::new(|| stand_in.write("{"))),
        (
            "no password",
            Box::new(|| stand_in.write(&json!({"url": stand_in.service.url()}).to_string())),
        ),
    ];
    for (case, make) in &cases {
        if path.is_dir() {
            fs::remove_dir(&path).unwrap();
        } else {
            let _ = fs::remove_file(&path);
        }
        make();
        let started = Instant::now();
        assert_refused(&inboxes, why, case).await;
        assert!(started.elapsed() < HUNG, "{case}");
    }

    let _ = fs::remove_file(&path);
    stand_in.write(&good);
    let (own, _other) = tokio::net::UnixStream::pair().unwrap();
    let other_user = own.peer_cred().unwrap().uid() + 1;
    let inboxes = stand_in.inboxes().as_user(other_user);
    assert_refused(&inboxes, why, "another owner").await;
    assert_eq!(stand_in.service.requests().len(), asked);
}

#[tokio::test]
async fn only_loopback_is_dialled() {
    let stand_in = StandIn::new();
    let inboxes = stand_in.inboxes();
    let port = stand_in.service.port();
    // Each would reach the stand-in, or nowhere, if it were dialled.
    for url in [
        format!("https://127.0.0.1:{port}"),
        format!("http://0.0.0.0:{port}"),
        format!("http://[::ffff:127.0.0.1]:{port}"),
        format!("http://192.0.2.1:{port}"),
        format!("http://example.invalid:{port}"),
        format!("http://localhost.example.invalid:{port}"),
        format!("http://user@127.0.0.1:{port}"),
        format!("http://:secret@127.0.0.1:{port}"),
        format!("http://127.0.0.1:{port}/proxy"),
        "http://127.0.0.1".to_owned(),
        format!("127.0.0.1:{port}"),
    ] {
        stand_in.write_url(&url);
        assert_refused(&inboxes, NoInbox::Unavailable("url"), &url).await;
    }
    assert!(stand_in.service.requests().is_empty());

    for url in [
        format!("http://127.0.0.1:{port}/"),
        format!("http://localhost:{port}"),
    ] {
        stand_in.write_url(&url);
        assert_eq!(inboxes.check(&target()).await, Ok(titled()), "{url}");
    }
    let v6 = Service::listen("[::1]:0");
    stand_in.write_url(&v6.url());
    assert_eq!(inboxes.deliver(&target(), "hello").await, queued());
    assert_eq!(v6.posts(), 1);
}

#[tokio::test]
async fn subagent_is_refused() {
    let stand_in = StandIn::new();
    let service = &stand_in.service;
    let inboxes = stand_in.inboxes();
    let session = |parent: Value| json!({"data": {"title": TITLE, "parentID": parent}}).to_string();

    service.on_get(sized("200 OK", &session(json!("ses_PARENT"))));
    assert_refused(&inboxes, NoInbox::Subagent, "a parent").await;
    assert_eq!(service.posts(), 0);

    for parent in [json!(""), json!(null)] {
        service.on_get(sized("200 OK", &session(parent)));
        assert_eq!(inboxes.check(&target()).await, Ok(titled()));
    }
    service.on_get(sized("200 OK", &json!({"data": {"title": ""}}).to_string()));
    assert_eq!(
        inboxes.check(&target()).await,
        Ok(SessionFacts::default()),
        "an empty title is none"
    );
}

#[tokio::test]
async fn refusals_are_not_delivered() {
    let stand_in = StandIn::new();
    let service = &stand_in.service;
    let inboxes = stand_in.inboxes();

    for (status, why) in [
        ("400 Bad Request", NoInbox::Unproven("status")),
        ("401 Unauthorized", NoInbox::Unavailable("login")),
        ("403 Forbidden", NoInbox::Unavailable("login")),
        ("404 Not Found", NoInbox::Gone),
        ("500 Internal Server Error", NoInbox::Unproven("status")),
    ] {
        service.on_get(sized(status, &session_body(TITLE)));
        assert_refused(&inboxes, why, status).await;
    }
    assert_eq!(service.posts(), 0);

    service.on_get(sized("200 OK", &session_body(TITLE)));
    for (status, why) in [
        ("400 Bad Request", NoInbox::Unproven("bad_request")),
        ("401 Unauthorized", NoInbox::Unavailable("login")),
        ("403 Forbidden", NoInbox::Unavailable("login")),
        ("404 Not Found", NoInbox::Gone),
    ] {
        service.on_post(sized(status, "{}"));
        let posts = service.posts();
        assert_eq!(
            inboxes.deliver(&target(), "hello").await,
            InboxOutcome::NotDelivered(why),
            "{status}"
        );
        assert_eq!(service.posts(), posts + 1, "{status}");
    }

    // A port nothing listens on refuses the connection.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = closed.local_addr().unwrap();
    drop(closed);
    stand_in.write_url(&format!("http://{address}"));
    assert_refused(&inboxes, NoInbox::Unavailable("connect"), "refused").await;
}

#[tokio::test]
async fn after_the_post_is_unknown() {
    let stand_in = StandIn::new();
    let service = &stand_in.service;
    let inboxes = stand_in.inboxes();

    for (case, answer) in [
        ("409", sized("409 Conflict", "{}")),
        ("500", sized("500 Internal Server Error", "{}")),
        ("503", sized("503 Service Unavailable", "{}")),
        ("302", sized("302 Found", "")),
        ("an interim answer", sized("100 Continue", "")),
        ("not HTTP", Answer::Send(b"nonsense\r\n\r\n".to_vec())),
        ("half a head", Answer::Send(b"HTTP/1.1 200 OK\r\n".to_vec())),
        ("a lost connection", Answer::Hang),
    ] {
        service.on_post(answer);
        let posts = service.posts();
        assert_eq!(
            inboxes.deliver(&target(), "hello").await,
            InboxOutcome::Unknown,
            "{case}"
        );
        assert_eq!(service.posts(), posts + 1, "{case}");
    }
}

#[tokio::test]
async fn a_silent_service_is_given_up_on() {
    let unasked = StandIn::new();
    unasked.service.on_get(Answer::Silent);
    let unanswered = StandIn::new();
    unanswered.service.on_post(Answer::Silent);
    let (checking, asking, posting) = (unasked.inboxes(), unasked.inboxes(), unanswered.inboxes());
    let to = target();

    let started = Instant::now();
    let (check, before, after) = tokio::join!(
        checking.check(&to),
        asking.deliver(&to, "hello"),
        posting.deliver(&to, "hello"),
    );
    assert!(started.elapsed() < HUNG, "{:?}", started.elapsed());
    assert_eq!(check, Err(NoInbox::Unproven("timeout")));
    assert_eq!(
        before,
        InboxOutcome::NotDelivered(NoInbox::Unproven("timeout"))
    );
    assert_eq!(after, InboxOutcome::Unknown);
    assert_eq!(unasked.service.posts(), 0);
    assert_eq!(unanswered.service.posts(), 1);
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let stand_in = StandIn::new();
    let service = &stand_in.service;
    let inboxes = stand_in.inboxes();
    let target_of_it = Service::start();
    let moved = |status: &str| {
        let location = format!(
            "Location: {}/api/session/{SESSION}\r\nContent-Length: 0\r\n",
            target_of_it.url()
        );
        reply(status, &location, "")
    };

    service.on_get(moved("302 Found"));
    assert_refused(&inboxes, NoInbox::Unproven("status"), "GET").await;
    service.on_get(sized("200 OK", &session_body(TITLE)));
    service.on_post(moved("307 Temporary Redirect"));
    assert_eq!(
        inboxes.deliver(&target(), "hello").await,
        InboxOutcome::Unknown
    );
    assert_eq!(service.posts(), 1);
    assert!(target_of_it.requests().is_empty());
}

#[tokio::test]
async fn rereads_the_service_file() {
    let stand_in = StandIn::new();
    let inboxes = stand_in.inboxes();
    assert_eq!(inboxes.deliver(&target(), "one").await, queued());

    let next = Service::start();
    stand_in.write(&StandIn::file(&next.url(), "NEXT-377-password"));
    let before = stand_in.service.requests().len();
    assert_eq!(inboxes.deliver(&target(), "two").await, queued());
    assert_eq!(stand_in.service.requests().len(), before);
    for request in next.requests() {
        assert_eq!(
            request.header("authorization"),
            Some("Basic b3BlbmNvZGU6TkVYVC0zNzctcGFzc3dvcmQ=")
        );
    }
    assert_eq!(next.posts(), 1);
}

#[test]
fn the_password_reaches_only_the_service() {
    let stand_in = StandIn::new();
    let service = &stand_in.service;
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    backend.capabilities.prompt_delivery = true;
    let server = PanelServer::start_with_backend(
        PanelServerConfig {
            options: wire_options(),
            agent_inbox: Some(Arc::new(stand_in.inboxes())),
            ..PanelServerConfig::default()
        },
        backend,
    );
    server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    let caller = McpCaller {
        agent_program: Some("opencode".to_owned()),
        ..cwd_caller(&server)
    };
    let mut wire = McpWire::open(&server, caller, Era::Legacy);
    let mut replies = Vec::new();
    let mut call = |wire: &mut McpWire, tool: &str, arguments: Value| {
        let params = json!({
            "name": tool,
            "arguments": arguments,
            "_meta": {"ai.opencode/sessionID": SESSION},
        });
        wire.send(&json!({"jsonrpc": "2.0", "id": "s", "method": "tools/call", "params": params}));
        let reply = wire.recv();
        replies.push(reply.to_string());
        tool_result(&reply)
    };

    // A refusal first, so its error text is among what is searched.
    service.on_get(sized("401 Unauthorized", "{}"));
    let subscribe = json!({"topics": ["agent/*"]});
    let refused = call(&mut wire, "subscribe_events", subscribe.clone());
    assert_eq!(refused.code(), "inbox_unavailable", "{refused:?}");
    service.on_get(sized("200 OK", &session_body(TITLE)));
    let subscribed = call(&mut wire, "subscribe_events", subscribe);
    assert!(!subscribed.is_error, "{subscribed:?}");
    assert_eq!(subscribed.body["delivery"], "inbox");
    let emitted = call(
        &mut wire,
        "emit_event",
        json!({"topic": "agent/own", "payload": {}}),
    );
    assert!(!emitted.is_error, "{emitted:?}");

    let mut other = McpWire::open(&server, cwd_caller(&server), Era::Legacy);
    let ping = json!({"topic": "agent/ping", "payload": {}});
    assert!(!other.tool("emit_event", ping).is_error);
    server.wait_audit(|line| line.ends_with("result=queued"));
    assert_eq!(service.posts(), 1);
    assert!(server.control.prompts().is_empty());

    let secrets = [
        PASSWORD,
        AUTHORIZATION.trim_start_matches("Basic "),
        "SENTINEL",
    ];
    for text in replies.iter().chain(&server.audit.lines()) {
        for secret in secrets {
            assert!(!text.contains(secret), "{text}");
        }
    }
    let requests = service.requests();
    assert!(!requests.is_empty());
    for request in &requests {
        assert_eq!(request.header("authorization"), Some(AUTHORIZATION));
        let rest = request
            .head
            .iter()
            .filter(|line| !line.starts_with("Authorization: "))
            .chain([&request.body]);
        for text in rest {
            for secret in secrets {
                assert!(!text.contains(secret), "{text}");
            }
        }
    }
}

/// The real `combined serve`, which finds the service by its own means: from the agents' home it
/// is given to the file that names it, and from there to the prompt it posts.
#[test]
fn the_daemon_process_delivers_to_the_service_its_file_names() {
    let scratch = ShortTempDir::new();
    let service = Service::start();
    let home = scratch.path().join("agents");
    let state = home.join(".local/state/opencode");
    fs::create_dir_all(&state).unwrap();
    write_private(
        &state.join("service.json"),
        &StandIn::file(&service.url(), PASSWORD),
    );
    let project = work_dir(&scratch);
    let paths = DaemonPaths::in_scratch(&scratch, "d");
    let config = write_daemon_config(&scratch, &paths, "fake");
    let mut command = combined_command(&scratch);
    command
        .env("COMBINE_TEST_FAKE_PROJECT", &project)
        .env("COMBINE_TEST_AGENT_HOME", &home);
    let mut daemon =
        DaemonProcess::spawn_command(&scratch, &paths, command, &["serve", "--config"], &config);
    daemon.wait_ready();

    let open = |program: Option<&str>| {
        let caller = McpCaller {
            terminal_id: None,
            terminal_socket: None,
            cwd: Some(project.to_str().unwrap().to_owned()),
            agent_socket: None,
            agent_program: program.map(str::to_owned),
        };
        let mut wire = McpWire::unopened(WireClient::open(daemon.socket()).0);
        wire.try_open(caller).unwrap();
        wire
    };
    let mut session = open(Some("opencode"));
    session.send(
        &json!({"jsonrpc": "2.0", "id": "s", "method": "tools/call", "params": {
            "name": "subscribe_events",
            "arguments": {"topics": ["agent/*"]},
            "_meta": {"ai.opencode/sessionID": SESSION},
        }}),
    );
    let subscribed = tool_result(&session.recv());
    assert!(!subscribed.is_error, "{subscribed:?}\n{}", daemon.log());
    assert_eq!(subscribed.body["delivery"], "inbox");

    let ping = json!({"topic": "agent/ping", "payload": {}});
    assert!(!open(None).tool("emit_event", ping).is_error);
    assert!(
        wait_until(ANSWER_WAIT, || daemon.log().lines().any(
            |line| line.ends_with("route=inbox agent=opencode result=queued")
        )),
        "{}",
        daemon.log()
    );
    assert_eq!(service.posts(), 1);
    let requests = service.requests();
    let posted = requests.last().unwrap();
    assert_eq!(
        posted.line(),
        format!("POST /api/session/{SESSION}/prompt HTTP/1.1")
    );
    assert_eq!(posted.header("authorization"), Some(AUTHORIZATION));
    let body: Value = serde_json::from_str(&posted.body).unwrap();
    assert!(body["text"].as_str().unwrap().contains("agent/ping"));
    let log = daemon.log();
    for secret in ["SENTINEL", AUTHORIZATION, SESSION, TITLE] {
        assert!(!log.contains(secret), "{secret}: {log}");
    }
}

#![cfg(feature = "test-support")]
//! `combined connect-client` as a client sees it: the examples of `docs/client-interface`, each
//! against a stand-in daemon, a whole one on the running server, and the note that leads to it.

mod daemon_support;

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::fs::{symlink, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    daemon_handshake, read_message, write_message, ClientMessage, DaemonMessage, ErrorCode,
    ErrorMessage, HostId, Questions, RequestId, Terminals, Tracker,
};
use combined::core::{ItemFields, TrackerCall};
use combined::model::ItemStatus;
use combined::testing::{PanelServer, PanelServerConfig, ShortTempDir, ANSWER_WAIT};
use daemon_support::combined_command;
use serde_json::{from_value, json, Value};

const HOST: &str = "0b6f3c52-7d1e-4a8b-9c34-5e2f1a7d8c90";
const T: u64 = 1_798_800_000_000;

/// Killed when the test ends.
struct Running(Child);

/// Programs are started one after another: on macOS a new pipe can get into a program that another
/// test starts at that moment, and then it stays open until that one ends.
fn alone<T>(start: impl FnOnce() -> T) -> T {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    start()
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Client {
    child: Running,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Client {
    /// Starts the command for the daemon at `socket`.
    fn start(scratch: &ShortTempDir, socket: &Path) -> Client {
        Client::start_with(scratch, socket, |_| {})
    }

    /// One that may be silent for `millis` only.
    fn start_short(scratch: &ShortTempDir, socket: &Path, millis: u64) -> Client {
        Client::start_with(scratch, socket, |command| {
            command.env("COMBINE_TEST_CLIENT_SILENCE_MS", millis.to_string());
        })
    }

    fn start_with(
        scratch: &ShortTempDir,
        socket: &Path,
        more: impl FnOnce(&mut Command),
    ) -> Client {
        let config = scratch.path().join("client.daemon.json");
        fs::write(&config, json!({"version": 1, "socket": socket}).to_string()).unwrap();
        let mut command = combined_command(scratch);
        command.args(["connect-client", "--config"]).arg(config);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        more(&mut command);
        let mut child = Running(alone(|| command.spawn()).unwrap());
        Client {
            stdin: child.0.stdin.take(),
            stdout: BufReader::new(child.0.stdout.take().unwrap()),
            child,
        }
    }

    fn say(&mut self, line: &str) {
        writeln!(self.stdin.as_mut().unwrap(), "{line}").unwrap();
    }

    fn hear(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("not a line: {line:?}"))
    }

    /// Ends stdin, if that is still open. It says no more, and exits with `code`.
    fn ends(mut self, code: i32) {
        drop(self.stdin.take());
        let mut rest = String::new();
        self.stdout.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "");
        assert_eq!(self.child.0.wait().unwrap().code(), Some(code));
    }
}

fn terminals(spaces: &Value) -> DaemonMessage {
    let list = json!({
        "request": 1, "terminals": [], "spaces": spaces, "backend": {"id": "fake", "instance": null},
    });
    DaemonMessage::Terminals(from_value::<Terminals>(list).unwrap())
}

fn tracker(items: &Value) -> DaemonMessage {
    DaemonMessage::Tracker(from_value::<Tracker>(json!({ "items": items })).unwrap())
}

fn questions(total: u64, questions: &Value) -> DaemonMessage {
    let list = json!({"total": total, "questions": questions});
    DaemonMessage::Questions(from_value::<Questions>(list).unwrap())
}

fn error(code: ErrorCode, message: &str) -> DaemonMessage {
    DaemonMessage::Error(ErrorMessage {
        code,
        message: message.to_owned(),
        request: None,
        attachment: None,
    })
}

fn example(name: &str) -> Vec<Value> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/client-interface/examples");
    let text = fs::read_to_string(folder.join(name)).unwrap();
    let lines: Vec<_> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(lines.len() > 1);
    lines
}

type Steps = Vec<Vec<DaemonMessage>>;
type StandIn = fn(&UnixStream, &Receiver<Vec<DaemonMessage>>);

/// The stand-in daemon: it welcomes, waits for the watch and sends what it is told to.
fn serves(stream: &UnixStream, told: &Receiver<Vec<DaemonMessage>>) {
    let host = HostId(HOST.to_owned());
    daemon_handshake(&mut &*stream, &mut &*stream, &host).unwrap();
    let watch = read_message::<ClientMessage, _>(&mut &*stream).unwrap();
    assert!(matches!(watch, Some(ClientMessage::WatchTerminals(_))));
    for message in told.iter().flatten() {
        write_message(&mut &*stream, &message).unwrap();
    }
}

/// Plays the example `name`: the client says its part, and the host must answer just its own.
/// Before each list and error the `daemon`, if there is one, sends the next of `steps`. It ends
/// the connection before the error `closed`.
fn play(name: &str, daemon: Option<StandIn>, steps: Steps) {
    play_with(name, daemon, steps, Client::start);
}

fn play_with(
    name: &str,
    daemon: Option<StandIn>,
    steps: Steps,
    start: impl FnOnce(&ShortTempDir, &Path) -> Client,
) {
    let scratch = ShortTempDir::new();
    let socket = scratch.path().join("d.sock");
    let (send, told) = channel();
    let mut send = Some(send);
    if let Some(daemon) = daemon {
        let listener = UnixListener::bind(&socket).unwrap();
        thread::spawn(move || daemon(&listener.accept().unwrap().0, &told));
    }
    let mut steps = steps.into_iter();
    let mut client = start(&scratch, &socket);
    let mut code = 0;
    for line in example(name) {
        if let Some(said) = line.get("client") {
            client.say(&said.to_string());
        } else if let Some(said) = line["client_text"].as_str() {
            client.say(said);
        } else {
            let mut wanted = line["host"].clone();
            if let Some(welcome) = wanted.get_mut("welcome") {
                welcome["combine"] = json!(env!("CARGO_PKG_VERSION"));
            } else if let Some(step) = steps.next() {
                send.as_ref().unwrap().send(step).unwrap();
            }
            if let Some(error) = wanted.get("error") {
                code = 1;
                if error["code"] == "closed" {
                    send = None;
                }
            }
            let mut heard = client.hear();
            if wanted["error"]["code"] == "silent" {
                // The tests don't wait so long as it says there.
                heard["error"]["say"] = wanted["error"]["say"].clone();
            }
            assert_eq!(heard, wanted, "{name}");
        }
    }
    assert!(steps.next().is_none());
    client.ends(code);
}

/// A thread of an item: one request with the user's one message.
fn thread_of(id: u64, text: &str, at: u64, delivery: &str, hold: Option<&str>) -> Value {
    json!({
        "agent": null, "hold": hold, "other_app": null, "drafts": [],
        "requests": [{
            "id": id, "origin": "user", "reached": false, "phase": "open", "progress": null,
            "messages": [{"from": "user", "text": text, "at_ms": at, "queued_ms": at,
                "delivery": delivery}],
            "created_ms": at, "updated_ms": at, "anchor": null,
        }],
    })
}

fn agent(app: &str, terminal: &str, presence: &str) -> Value {
    json!({"terminal": terminal, "app": app, "presence": presence})
}

/// An item with `fields` in the place of the plain ones.
fn item(id: u64, space: &str, title: &str, status: &str, fields: Value) -> Value {
    let mut item = json!({
        "id": id, "space": space, "title": title, "status": status, "detail": null, "links": [],
        "owner": null, "written_ms": T, "checked_ms": T + 1_000, "status_ms": T, "wait": null,
        "done_by": null, "postponed_until_ms": null, "start": null, "answer": null,
        "answer_to": null,
    });
    let Value::Object(fields) = fields else {
        panic!("no fields");
    };
    item.as_object_mut().unwrap().extend(fields);
    item
}

const BAKERY: &str = "/home/me/bakery";
const GARDEN: &str = "/home/me/garden";

fn rye_or_wheat() -> Value {
    json!({
        "space": BAKERY, "panel": "plan", "title": "The plan", "closed": false, "request": 9,
        "asking": 2, "text": "Rye or wheat?\nBoth are there.", "cut": false, "asked_ms": T + 5_000,
        "agent": agent("claude", "hc:t1", "here"),
    })
}

fn bakery() -> DaemonMessage {
    terminals(&json!([
        {"id": BAKERY, "kind": "folder", "terminals": [], "name": "Bakery", "sessions": []},
    ]))
}

#[test]
fn the_tracker_is_told_whole_at_each_change() {
    let claude = || agent("claude", "hc:t1", "here");
    let menu = |status: &str, start: Value, at: u64| {
        let links = json!([
            {"url": "https://example.com/menu"}, {"panel": {"id": "plan", "title": "The plan"}},
            {"panel": {"id": "old", "title": null}}, {"file": "docs/menu.md"},
        ]);
        let detail = "Three **short** pages.\n\n- bread\n- cakes";
        let mut fields =
            json!({"detail": detail, "links": links, "owner": claude(), "start": start});
        if at > T {
            fields["written_ms"] = json!(at);
            fields["checked_ms"] = json!(at);
            fields["status_ms"] = json!(at);
        }
        item(12, BAKERY, "Write the spring menu", status, fields)
    };
    let started = |delivery, hold| thread_of(41, "start item 12", T + 2_000, delivery, hold);
    let items = json!([
        menu("todo", started("queued", Some("busy")), T),
        item(
            13,
            GARDEN,
            "Which tulips?",
            "waiting_on_operator",
            json!({
                "owner": agent("codex", "hc:t2", "moved"), "wait": 3,
                "postponed_until_ms": T + 86_400_000,
            })
        ),
        item(
            14,
            BAKERY,
            "May I order the flour?",
            "waiting_on_operator",
            json!({
                "owner": claude(), "wait": 5, "answer_to": 5,
                "answer": thread_of(42, "Yes, 20 kg", T + 3_000, "sent", None),
            })
        ),
        item(
            15,
            BAKERY,
            "Is the oven free on Monday?",
            "waiting_on_operator",
            json!({
                "owner": agent("opencode", "hc:t3", "gone"), "wait": 7, "answer_to": 6,
                "answer": thread_of(43, "It is", T + 4_000, "queued", Some("gone")),
            })
        ),
        // Its answer is no longer of interest.
        item(
            16,
            GARDEN,
            "Water the seedlings",
            "done",
            json!({
                "owner": agent("claude", "hc:t4", "other_program"), "done_by": "user", "answer_to": 2,
                "answer": thread_of(44, "Today", T, "sent", None),
            })
        ),
        item(
            17,
            GARDEN,
            "Repair the fence",
            "blocked",
            json!({"detail": "Waits for the wood."})
        ),
    ]);
    let north = json!({
        "space": GARDEN, "panel": "beds", "title": null, "closed": true, "request": 10,
        "asking": 1, "text": "North or so…", "cut": true, "asked_ms": T + 6_000, "agent": null,
    });
    let later = json!([menu("in_progress", started("sent", None), T + 7_000)]);
    let first = vec![
        tracker(&items),
        questions(102, &json!([rye_or_wheat(), north])),
        bakery(),
    ];
    // Terminals that change nothing of this make no line.
    let steps = vec![first, vec![bakery(), tracker(&later)]];
    play("tracker.jsonl", Some(serves), steps);
}

#[test]
fn a_list_that_does_not_fit_is_not_an_empty_one() {
    let first = vec![
        tracker(&Value::Null),
        questions(1, &json!([rye_or_wheat()])),
        bakery(),
    ];
    play("too-large.jsonl", Some(serves), vec![first]);
}

#[test]
fn each_error_has_its_own_code() {
    play("version.jsonl", None, vec![]);
    play("not-running.jsonl", None, vec![]);
    let other = |stream: &UnixStream, _: &Receiver<Vec<DaemonMessage>>| {
        let hello = read_message::<ClientMessage, _>(&mut &*stream).unwrap();
        assert!(matches!(hello, Some(ClientMessage::Hello(_))));
        let refusal = error(ErrorCode::VersionMismatch, "another protocol");
        write_message(&mut &*stream, &refusal).unwrap();
    };
    play("updating.jsonl", Some(other), vec![]);
    play("closed.jsonl", Some(serves), vec![vec![bakery()]]);
    play("bad-request.jsonl", Some(serves), vec![vec![bakery()]]);
    let refusal = error(ErrorCode::Internal, "the list can't\nbe read");
    play("failed.jsonl", Some(serves), vec![vec![refusal]]);
    let short = |scratch: &ShortTempDir, socket: &Path| Client::start_short(scratch, socket, 1_500);
    play_with("silent.jsonl", Some(serves), vec![vec![bakery()]], short);
}

/// The client's first line, and what it is told for it.
#[track_caller]
fn refused(line: &str, socket: &Path, scratch: &ShortTempDir, code: &str) {
    let mut client = Client::start(scratch, socket);
    client.say(line);
    let answer = client.hear();
    assert_eq!(answer["error"]["code"], code, "{answer}");
    assert_eq!(answer.as_object().unwrap().len(), 1);
    assert!(answer["error"]["say"].as_str().unwrap().len() <= 300);
    client.ends(1);
}

#[test]
fn what_comes_first_must_be_a_hello_and_a_daemon_must_answer() {
    let scratch = ShortTempDir::new();
    let nobody = scratch.path().join("none.sock");
    let long = json!({"hello": {"versions": [1], "name": "x".repeat(16 * 1024)}}).to_string();
    for line in [
        r#"{"act":{}}"#,
        r#"{"hello":1}"#,
        r#"{"hello":{}}"#,
        "[1]",
        "GET / HTTP/1.1",
        &long,
    ] {
        refused(line, &nobody, &scratch, "bad_request");
    }
    let hello = r#"{"hello":{"versions":[1]}}"#;
    refused(r#"{"hello":{"versions":[]}}"#, &nobody, &scratch, "version");
    refused(
        hello,
        &scratch.path().join("x".repeat(200)),
        &scratch,
        "failed",
    );
    // A daemon with all its connections closes at once.
    let full = scratch.path().join("full.sock");
    let listener = UnixListener::bind(&full).unwrap();
    thread::spawn(move || drop(listener.accept()));
    refused(hello, &full, &scratch, "closed");
    // The socket's file is there, but nobody listens.
    let left = scratch.path().join("left.sock");
    drop(UnixListener::bind(&left).unwrap());
    refused(hello, &left, &scratch, "not_running");
    // A client that goes before it said anything.
    Client::start(&scratch, &nobody).ends(0);
}

const HELLO: &str = r#"{"hello":{"versions":[1]}}"#;

/// A stand-in daemon that says nothing. The receiver has its connection, which is open as long as
/// the test keeps it.
fn mute(scratch: &ShortTempDir) -> (PathBuf, Receiver<UnixStream>) {
    let socket = scratch.path().join("mute.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (send, connections) = channel();
    thread::spawn(move || send.send(listener.accept().unwrap().0));
    (socket, connections)
}

#[test]
fn a_client_may_leave_while_the_daemon_has_not_answered() {
    let scratch = ShortTempDir::new();
    let (socket, connections) = mute(&scratch);
    let mut client = Client::start(&scratch, &socket);
    client.say(HELLO);
    let _open = connections.recv_timeout(ANSWER_WAIT).unwrap();
    let left = Instant::now();
    client.ends(0);
    assert!(
        left.elapsed() < Duration::from_secs(5),
        "it waited for the daemon"
    );
}

#[test]
fn what_a_client_says_before_the_daemon_answers_is_not_kept() {
    let scratch = ShortTempDir::new();
    let (socket, connections) = mute(&scratch);
    let mut client = Client::start(&scratch, &socket);
    client.say(HELLO);
    let _open = connections.recv_timeout(ANSWER_WAIT).unwrap();
    let line = json!({"later": "x".repeat(16_000)}).to_string();
    for _ in 0..6_000 {
        client.say(&line);
    }
    // All but a pipe's worth of the 96 MB was read.
    let pid = client.child.0.id().to_string();
    let mut ps = Command::new("ps");
    let ps = alone(|| ps.args(["-o", "rss=", "-p", &pid]).output()).unwrap();
    let kilobytes: u64 = String::from_utf8(ps.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(kilobytes < 60_000, "it holds {kilobytes} KB");
    client.ends(0);
}

/// The daemon puts an error in the place of a list of terminals that doesn't fit a frame.
#[test]
fn too_many_terminals_do_not_end_the_tracker() {
    let scratch = ShortTempDir::new();
    let socket = scratch.path().join("d.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (send, told) = channel();
    thread::spawn(move || serves(&listener.accept().unwrap().0, &told));
    let too_large = |request| {
        DaemonMessage::Error(ErrorMessage {
            code: ErrorCode::Internal,
            message: "the terminal list is larger than one frame".to_owned(),
            request,
            attachment: None,
        })
    };
    let items = |title: &str| tracker(&json!([item(1, BAKERY, title, "blocked", json!({}))]));
    let mut client = Client::start(&scratch, &socket);
    client.say(HELLO);
    assert_eq!(client.hear()["welcome"]["version"], 1);
    send.send(vec![items("One"), too_large(Some(RequestId(1)))])
        .unwrap();
    let told = client.hear();
    let told = &told["tracker"]["items"][0];
    assert_eq!(
        (&told["title"], &told["space"]["name"]),
        (&json!("One"), &json!("bakery"))
    );
    // It may fit later, or be so again: then no old name is left.
    for (now, name) in [(bakery(), "Bakery"), (too_large(None), "bakery")] {
        send.send(vec![now]).unwrap();
        let told = client.hear();
        assert_eq!(told["tracker"]["items"][0]["space"]["name"], name);
    }
    send.send(vec![too_large(None), items("Two")]).unwrap();
    assert_eq!(client.hear()["tracker"]["items"][0]["title"], "Two");
    // No other error of that code is passed over.
    send.send(vec![error(ErrorCode::Internal, "the count is larger")])
        .unwrap();
    assert_eq!(client.hear()["error"]["code"], "failed");
    client.ends(1);
}

/// Waits until the daemon at the other end of `stream` was let go of.
fn is_let_go(stream: &UnixStream) {
    let _ = stream.set_read_timeout(Some(ANSWER_WAIT));
    let mut rest = Vec::new();
    (&*stream)
        .read_to_end(&mut rest)
        .expect("its connection was kept");
}

#[test]
fn a_client_that_says_nothing_is_let_go() {
    let scratch = ShortTempDir::new();
    let (socket, connections) = mute(&scratch);
    let mut client = Client::start_short(&scratch, &socket, 1_500);
    client.say(HELLO);
    let daemon = connections.recv_timeout(ANSWER_WAIT).unwrap();
    daemon_handshake(&mut &daemon, &mut &daemon, &HostId(HOST.to_owned())).unwrap();
    write_message(&mut &daemon, &bakery()).unwrap();
    assert_eq!(client.hear()["welcome"]["version"], 1);
    assert_eq!(client.hear()["tracker"]["items"], json!([]));
    // Signs of life keep it for longer than it may be silent.
    for _ in 0..10 {
        thread::sleep(Duration::from_millis(300));
        client.say(r#"{"alive":{}}"#);
    }
    assert!(client.child.0.try_wait().unwrap().is_none());
    assert_eq!(client.hear()["error"]["code"], "silent");
    is_let_go(&daemon);
    client.ends(1);
}

#[test]
fn a_client_that_reads_nothing_is_let_go() {
    let scratch = ShortTempDir::new();
    let (socket, connections) = mute(&scratch);
    let mut client = Client::start_short(&scratch, &socket, 1_500);
    client.say(HELLO);
    let daemon = connections.recv_timeout(ANSWER_WAIT).unwrap();
    daemon_handshake(&mut &daemon, &mut &daemon, &HostId(HOST.to_owned())).unwrap();
    // More than a pipe holds.
    let long = item(1, BAKERY, &"x".repeat(500_000), "blocked", json!({}));
    write_message(&mut &daemon, &tracker(&json!([long]))).unwrap();
    write_message(&mut &daemon, &bakery()).unwrap();
    let begun = Instant::now();
    let mut stdin = client.stdin.take().unwrap();
    // It says that it is there all the time.
    while client.child.0.try_wait().unwrap().is_none() {
        assert!(begun.elapsed() < ANSWER_WAIT * 2, "its connection was kept");
        let _ = writeln!(stdin, r#"{{"alive":{{}}}}"#);
        thread::sleep(Duration::from_millis(100));
    }
    assert!(begun.elapsed() >= Duration::from_millis(1_500));
    assert_eq!(client.child.0.wait().unwrap().code(), Some(1));
    is_let_go(&daemon);
}

/// It needs longer in all than it may take nothing for. A full pipe on Linux has no room again
/// before a page of 4 KiB was read.
#[test]
fn a_client_that_reads_slowly_is_kept() {
    reads_slowly(5_000);
}

/// It takes less in all than is written at a time.
#[cfg(target_os = "macos")]
#[test]
fn a_client_that_reads_a_few_bytes_at_a_time_is_kept() {
    reads_slowly(16);
}

fn reads_slowly(at_a_time: usize) {
    let scratch = ShortTempDir::new();
    let (socket, connections) = mute(&scratch);
    let mut client = Client::start_short(&scratch, &socket, 1_500);
    client.say(HELLO);
    let daemon = connections.recv_timeout(ANSWER_WAIT).unwrap();
    daemon_handshake(&mut &daemon, &mut &daemon, &HostId(HOST.to_owned())).unwrap();
    let title = "x".repeat(200_000);
    let long = item(1, BAKERY, &title, "blocked", json!({}));
    write_message(&mut &daemon, &tracker(&json!([long]))).unwrap();
    write_message(&mut &daemon, &bakery()).unwrap();
    assert_eq!(client.hear()["welcome"]["version"], 1);
    // Past what was read ahead here, so that each byte is one that the host can write on for.
    let ahead = client.stdout.buffer().len();
    let mut text = vec![0; ahead];
    client.stdout.read_exact(&mut text).unwrap();
    for _ in 0..25 {
        thread::sleep(Duration::from_millis(200));
        client.say(r#"{"alive":{}}"#);
        let mut few = vec![0; at_a_time];
        client.stdout.get_mut().read_exact(&mut few).unwrap();
        text.extend(few);
    }
    client.stdout.read_until(b'\n', &mut text).unwrap();
    let told: Value = serde_json::from_slice(&text).unwrap();
    assert_eq!(told["tracker"]["items"][0]["title"], title);
    client.ends(0);
}

/// The example for clients of what a later release may send has an unknown word wherever the host
/// has words, and is made as all others are.
#[test]
fn the_example_of_a_later_release_has_every_kind_of_unknown_word() {
    let lines = example("later-release.jsonl");
    let host = || lines.iter().filter_map(|line| line.get("host"));
    let tracker = host().find_map(|line| line.get("tracker")).unwrap();
    let items = tracker["items"].as_array().unwrap();
    let known = json!([
        "todo",
        "in_progress",
        "waiting",
        "blocked",
        "done",
        "here",
        "moved",
        "other_program",
        "gone",
        "queued",
        "sending",
        "sent",
        "unsure",
        "busy",
        "no_agent",
        "old",
        "not_saved",
        "unavailable",
        "agent",
        "user",
    ]);
    let known = known.as_array().unwrap();
    for place in [
        "/status",
        "/agent/presence",
        "/start/state",
        "/start/held",
        "/answer/held",
        "/done_by",
    ] {
        let words = items.iter().filter_map(|item| item.pointer(place));
        let mut words = words.filter(|word| word.is_string());
        assert!(words.any(|word| !known.contains(word)), "{place}");
    }
    let code = host().find_map(|line| line.pointer("/error/code")).unwrap();
    assert_eq!(code, "tired");
}

/// Against the whole daemon.
#[test]
fn it_follows_the_running_server() {
    let server = PanelServer::start(PanelServerConfig::default());
    let call = |call| server.panels.tracker(&server.space, None, call);
    let fields = |title: &str, status| ItemFields {
        title: Some(title.to_owned()),
        status: Some(status),
        ..ItemFields::default()
    };
    let scratch = ShortTempDir::new();
    let mut client = Client::start(&scratch, &server.socket);
    client.say(r#"{"hello":{"versions":[1]}}"#);
    assert_eq!(client.hear()["welcome"]["version"], 1);
    let empty = json!({"items": [], "questions": [], "questions_total": 0});
    assert_eq!(client.hear()["tracker"], empty);
    let added = call(TrackerCall::Add {
        key: None,
        fields: fields("Look at it", ItemStatus::WaitingOnOperator),
    });
    let id = added.unwrap().unwrap().item.id;
    let told = client.hear();
    let told = &told["tracker"]["items"][0];
    assert_eq!(
        (&told["id"], &told["status"], &told["counts"]),
        (&json!(id), &json!("waiting"), &json!(true))
    );
    let folder = server.space.0.rsplit('/').next().unwrap();
    assert_eq!(told["space"], json!({"id": server.space.0, "name": folder}));
    let fields = fields("It was looked at", ItemStatus::Done);
    call(TrackerCall::Update { id, fields }).unwrap().unwrap();
    let told = client.hear();
    let told = &told["tracker"]["items"][0];
    assert_eq!(
        (&told["title"], &told["done_by"], &told["counts"]),
        (&json!("It was looked at"), &json!("agent"), &json!(false))
    );
    client.ends(0);
}

/// Starts the daemon with its config in the scratch home folder, by `program`, and waits for it.
fn serve(scratch: &ShortTempDir, program: &Path, args: &[&str]) -> (Running, PathBuf) {
    let socket = scratch.path().join("d.sock");
    let config = scratch.path().join("home/.config/combine/daemon.json");
    let (backend, data) = ("fake", scratch.path().join("data"));
    let text = json!({"version": 1, "backend": backend, "data_dir": data, "socket": socket});
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, text.to_string()).unwrap();
    // Its environment has nothing but this home folder.
    let mut command = Command::new(program);
    command.env_clear().env("HOME", scratch.path().join("home"));
    command.arg("serve").args(args).stdin(Stdio::null());
    let daemon = Running(alone(|| command.spawn()).unwrap());
    let deadline = Instant::now() + ANSWER_WAIT;
    while UnixStream::connect(&socket).is_err() {
        assert!(Instant::now() < deadline, "the daemon did not serve");
        thread::sleep(Duration::from_millis(10));
    }
    (daemon, config)
}

/// The path is the one the daemon was started by, though that is a link.
#[test]
fn the_note_leads_to_the_daemon_with_the_default_config() {
    let scratch = ShortTempDir::new();
    let note = scratch.path().join("home/.config/combine/client.json");
    let built = Path::new(env!("CARGO_BIN_EXE_combined"));
    let link = scratch.path().join("combined");
    symlink(built, &link).unwrap();
    // It is there as soon as the daemon answers, so the handshake is waited for.
    let answers = || {
        let mut client = Client::start(&scratch, &scratch.path().join("d.sock"));
        client.say(r#"{"hello":{"versions":[1]}}"#);
        assert_eq!(client.hear()["welcome"]["version"], 1);
        assert_eq!(client.hear()["tracker"]["items"], json!([]));
        client.ends(0);
    };
    let own = scratch.path().join("home/.config/combine/daemon.json");
    let (daemon, config) = serve(&scratch, built, &["--config", own.to_str().unwrap()]);
    answers();
    assert!(!note.exists());
    drop(daemon);

    fs::write(&note, "an older one").unwrap();
    let (daemon, _) = serve(&scratch, &link, &[]);
    answers();
    let text = fs::read_to_string(&note).unwrap();
    let wanted = json!({"version": 1, "program": link});
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), wanted);
    assert_eq!(
        fs::metadata(&note).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let names = fs::read_dir(config.parent().unwrap()).unwrap();
    assert!(!names
        .flatten()
        .any(|name| name.file_name().to_string_lossy().contains("tmp")));
    drop(daemon);
    assert!(note.exists());
}

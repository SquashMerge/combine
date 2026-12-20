#![cfg(feature = "test-support")]
//! The real `combined serve` process: its socket, its locks, its identity and its exit codes.
//! Every daemon runs on explicit paths under the test's scratch dir with a cleared environment.

mod common;
mod daemon_support;
#[path = "daemon_support/mcp_https.rs"]
mod mcp_https;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, CreateAndPlace, CreateParams, DaemonMessage, ErrorCode, ErrorMessage,
    GetExecutionManifest, GetPanelResult, PanelState, Panels, RequestId, WatchLayout,
    WatchTerminals,
};
use combined::model::{parse_host_settings, plugin_hash, PluginInstall, Release, Scope, TrustFile};
use combined::testing::ANSWER_WAIT;
use daemon_support::{
    combined_command, run_to_exit, wait_until, work_dir, write_daemon_config, DaemonPaths,
    DaemonProcess, ShortTempDir, WireClient,
};
use mcp_https::{HttpsServer, Reply, Request, CA_PEM};
use serde_json::{json, Value};
use tokio::sync::watch;

fn code(status: ExitStatus) -> Option<i32> {
    status.code()
}

fn host_id_of(socket: &Path) -> String {
    let (_client, welcome) = WireClient::open(socket);
    welcome.host_id.0
}

fn start(scratch: &ShortTempDir, paths: &DaemonPaths) -> DaemonProcess {
    let mut daemon = DaemonProcess::spawn(scratch, paths, "fake");
    daemon.wait_ready();
    daemon
}

#[test]
fn daemon_process_socket_is_0600() {
    let scratch = ShortTempDir::new();
    let paths = DaemonPaths::in_scratch(&scratch, "a");
    let _daemon = start(&scratch, &paths);

    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&paths.socket), 0o600);
    assert_eq!(mode(&paths.data_dir), 0o700);
    assert_eq!(mode(&paths.data_dir.join("host.json")), 0o600);
}

#[test]
fn second_daemon_on_the_same_data_dir_exits_and_the_first_keeps_serving() {
    let scratch = ShortTempDir::new();
    let first_paths = DaemonPaths::in_scratch(&scratch, "a");
    let mut first = start(&scratch, &first_paths);
    let id = host_id_of(&first_paths.socket);

    // A different socket, so only the data directory's lock can stop it.
    let second_paths = DaemonPaths::in_scratch(&scratch, "b")
        .with_data_dir(&scratch, first_paths.data_dir.clone())
        .with_socket(&scratch, scratch.sock("b.sock"));
    let mut second = DaemonProcess::spawn(&scratch, &second_paths, "fake");
    assert_eq!(code(second.wait_exit()), Some(2));
    assert!(
        second
            .log()
            .contains("combined: another combined is using data dir"),
        "{}",
        second.log()
    );
    assert!(!second_paths.socket.exists());

    assert!(first.is_running());
    assert_eq!(host_id_of(&first_paths.socket), id);
}

#[test]
fn second_daemon_with_another_data_dir_cannot_take_the_socket() {
    let scratch = ShortTempDir::new();
    let first_paths = DaemonPaths::in_scratch(&scratch, "a");
    let mut first = start(&scratch, &first_paths);

    let second_paths =
        DaemonPaths::in_scratch(&scratch, "b").with_socket(&scratch, first_paths.socket.clone());
    let mut second = DaemonProcess::spawn(&scratch, &second_paths, "fake");
    assert_eq!(code(second.wait_exit()), Some(2));
    assert!(
        second
            .log()
            .contains("combined: another combined is serving"),
        "{}",
        second.log()
    );

    assert!(first.is_running());
    host_id_of(&first_paths.socket);
}

#[test]
fn daemon_process_reuses_its_host_id_across_restarts() {
    let scratch = ShortTempDir::new();
    let paths = DaemonPaths::in_scratch(&scratch, "a");
    let mut first = start(&scratch, &paths);
    let id = host_id_of(&paths.socket);
    first.kill();
    assert!(paths.socket.exists(), "a killed daemon leaves its socket");

    let _second = start(&scratch, &paths);
    assert_eq!(host_id_of(&paths.socket), id);
    assert!(!paths.data_dir.join("state.json").exists());
}

#[test]
fn daemon_process_refuses_a_corrupt_host_json() {
    let scratch = ShortTempDir::new();
    let paths = DaemonPaths::in_scratch(&scratch, "a");
    fs::create_dir_all(&paths.data_dir).unwrap();
    let host_json = paths.data_dir.join("host.json");
    fs::write(&host_json, b"{ not json").unwrap();

    let mut daemon = DaemonProcess::spawn(&scratch, &paths, "fake");
    assert_eq!(code(daemon.wait_exit()), Some(2));
    assert!(daemon.log().contains("host.json"), "{}", daemon.log());
    assert_eq!(fs::read(&host_json).unwrap(), b"{ not json");
    assert!(!paths.socket.exists());
}

#[test]
fn herdr_core_backend_with_unreachable_socket_fails_at_start() {
    let scratch = ShortTempDir::new();
    let paths = DaemonPaths::in_scratch(&scratch, "a");
    let mut daemon = DaemonProcess::spawn(&scratch, &paths, "herdr-core");
    assert_eq!(code(daemon.wait_exit()), Some(3));
    let log = daemon.log();
    assert!(
        log.contains(paths.herdr_core_socket.to_str().unwrap()),
        "{log}"
    );
    assert!(log.contains("daemon.json"), "{log}");
    assert!(
        !paths.socket.exists(),
        "a failed start must leave no socket"
    );
}

#[test]
fn herdr_core_backend_that_closes_before_hello_fails_at_start() {
    let scratch = ShortTempDir::new();
    let paths = DaemonPaths::in_scratch(&scratch, "a");
    // A stand-in for herdr-core's socket: it accepts one connection and closes it unanswered.
    fs::create_dir_all(paths.herdr_core_socket.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&paths.herdr_core_socket).unwrap();
    listener.set_nonblocking(true).unwrap();

    let mut daemon = DaemonProcess::spawn(&scratch, &paths, "herdr-core");
    assert!(
        wait_until(ANSWER_WAIT, || listener.accept().is_ok()),
        "the daemon never connected to herdr-core's socket"
    );
    assert_eq!(code(daemon.wait_exit()), Some(3));
    let log = daemon.log();
    let prefix = format!(
        "cannot start the herdr-core backend on {}",
        paths.herdr_core_socket.display()
    );
    assert!(log.contains(&prefix), "{log}");
    assert!(log.contains("hello"), "{log}");
    assert!(!log.contains("no herdr-core adapter"), "{log}");
    assert!(!paths.socket.exists());
    drop(listener);
}

#[test]
fn serve_with_a_bad_config_exits_2() {
    let scratch = ShortTempDir::new();

    // Each case has its own name, so its own log: a message can only come from its own run.
    for (index, (text, needle)) in [
        (r#"{"version": 1, "typo": true}"#, "typo"),
        (r#"{"version": 2}"#, "version 2"),
        (r#"{"version": 1, "socket": "relative.sock"}"#, "absolute"),
        ("not json", "invalid"),
    ]
    .into_iter()
    .enumerate()
    {
        let paths = DaemonPaths::in_scratch(&scratch, &format!("bad{index}"));
        let dir = scratch.path().join(&paths.name);
        fs::create_dir_all(&dir).unwrap();
        let config = dir.join("daemon.json");
        fs::write(&config, text).unwrap();
        let mut daemon =
            DaemonProcess::spawn_with(&scratch, &paths, &["serve", "--config"], &config);
        assert_eq!(code(daemon.wait_exit()), Some(2), "{text}");
        let log = daemon.log();
        assert!(log.starts_with("combined: "), "{text}: {log}");
        assert!(log.contains(needle), "{text}: {log}");
        assert_eq!(log.matches("combined: ").count(), 1, "{text}: {log}");
    }

    let paths = DaemonPaths::in_scratch(&scratch, "bad-missing");
    let dir = scratch.path().join(&paths.name);
    fs::create_dir_all(&dir).unwrap();
    let missing = dir.join("missing.json");
    let mut daemon = DaemonProcess::spawn_with(&scratch, &paths, &["serve", "--config"], &missing);
    assert_eq!(code(daemon.wait_exit()), Some(2));
    assert!(daemon.log().contains("does not exist"), "{}", daemon.log());
}

#[test]
fn daemon_process_opens_no_network_socket() {
    let scratch = ShortTempDir::new();
    let paths = DaemonPaths::in_scratch(&scratch, "a");
    let daemon = start(&scratch, &paths);

    let (mut client, _) = WireClient::open(&paths.socket);
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(1),
    }));
    loop {
        if let DaemonMessage::Terminals(_) = client.recv() {
            break;
        }
    }

    let lsof = ["/usr/sbin/lsof", "lsof"]
        .into_iter()
        .find(|name| Command::new(name).arg("-v").output().is_ok());
    let Some(lsof) = lsof else {
        eprintln!("skipped: lsof is not available");
        return;
    };
    let pid = daemon.pid().to_string();
    let list = |kind: &str| {
        let mut command = Command::new(lsof);
        command.args(["-a", "-p", &pid, kind]);
        let output = run_to_exit(command, ANSWER_WAIT);
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    assert_eq!(list("-i"), "", "the daemon has a network socket open");
    let unix = list("-U");
    assert!(unix.contains("combined.sock"), "{unix}");
}

const BEARER_ENV: &str = "MCP_DAEMON_BEARER";
const BEARER_VALUE: &str = "fixture-private-bearer-value";
const CALL_ARG: &str = "fixture-private-call-argument";
const RAW_PEER_ERROR: &str = "fixture-private-peer-error";
/// How a refused `get_execution_manifest` ends while a known change to the space's settings or
/// plugin lockfile is being read (SPEC, `get_execution_manifest`).
const INPUTS_READING: &str =
    "a change to the space's settings or plugin lockfile is still being read";

/// A failed wait's message: what it waited for, and the error's code, request and text.
fn ipc_failure(what: &str, error: &ErrorMessage) -> String {
    format!(
        "waiting for {what}: IPC error {:?} for request {:?}: {}",
        error.code, error.request, error.message
    )
}

struct McpDaemon {
    daemon: DaemonProcess,
    client: WireClient,
    space: String,
    request: u64,
}

impl McpDaemon {
    fn start(scratch: &ShortTempDir, https: Option<&HttpsServer>, servers: Vec<Value>) -> Self {
        let project = work_dir(scratch);
        fs::create_dir_all(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let paths = DaemonPaths::in_scratch(scratch, "mcp");
        let config = write_daemon_config(scratch, &paths, "fake");
        let dir = config.parent().unwrap();

        let mut settings = json!({"version":1, "mcp":{"servers":servers}});
        let parsed = parse_host_settings(&settings.to_string()).unwrap();
        let mut caps = Vec::new();
        let mut panels = serde_json::Map::new();
        let mut loaders = Vec::new();
        for server in parsed.mcp().servers() {
            let label = &server.label;
            settings["mcp"]["approvals"][label] = json!({
                "hash":server.definition_hash, "tools":["Read"]
            });
            caps.push(format!("{label}/Read"));
            let loader = format!("{label}.js");
            panels.insert(
                label.clone(),
                json!({
                    "title":label, "produces":"combine/log@1", "loader":loader,
                }),
            );
            let source = format!(
                r#"export default async function load(ctx) {{
                    let value;
                    try {{
                        value = await ctx.mcp.call({label}, "Read", {{ marker: {arg} }});
                    }} catch (e) {{
                        value = {{ name: e.name, code: e.code, message: e.message }};
                    }}
                    return [{{ at: "2023-11-14T22:00:00Z", text: JSON.stringify(value) }}];
                }}"#,
                label = json!(label),
                arg = json!(CALL_ARG),
            );
            loaders.push((loader, source));
        }
        fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
        let manifest = json!({
            "version":1, "name":"fixture", "release":"1.0.0",
            "capabilities":{"mcp":caps}, "panels":panels,
        });
        loaders.push(("plugin.json".to_owned(), manifest.to_string()));
        let hash = plugin_hash(
            &loaders
                .iter()
                .map(|(name, text)| (name.as_str(), text.as_bytes()))
                .collect::<Vec<_>>(),
        );
        let store = dir.join("plugins").join(&hash);
        fs::create_dir_all(&store).unwrap();
        for (name, text) in loaders {
            fs::write(store.join(name), text).unwrap();
        }
        let trust = TrustFile::empty()
            .with_install(PluginInstall {
                scope: Scope::Project(project.to_str().unwrap().to_owned()),
                name: "fixture".to_owned(),
                release: Release::parse("1.0.0").unwrap(),
                hash,
                at_ms: 1,
            })
            .unwrap();
        fs::write(dir.join("trust.json"), trust.encode()).unwrap();

        let mut command = combined_command(scratch);
        command
            .current_dir(scratch.path())
            .env("COMBINE_TEST_FAKE_PROJECT", &project)
            .env(BEARER_ENV, BEARER_VALUE);
        if let Some(https) = https {
            let ca = dir.join("ca.pem");
            fs::write(&ca, CA_PEM).unwrap();
            command
                .env("COMBINE_TEST_MCP_CA_FILE", ca)
                .env("COMBINE_TEST_MCP_HTTPS_URL", &https.uri);
        }
        let mut daemon =
            DaemonProcess::spawn_command(scratch, &paths, command, &["serve", "--config"], &config);
        daemon.wait_ready();
        let (client, _) = WireClient::open(daemon.socket());
        let mut rig = Self {
            daemon,
            client,
            space: project.to_str().unwrap().to_owned(),
            request: 0,
        };
        rig.watch();
        rig.until("the project's panels to load", |message| match message {
            DaemonMessage::Panels(panels) if panels.error.is_none() => Some(()),
            _ => None,
        });
        rig
    }

    fn next_request(&mut self) -> RequestId {
        self.request += 1;
        RequestId(self.request)
    }

    fn watch(&mut self) -> RequestId {
        let request = self.next_request();
        self.client.send(&ClientMessage::WatchLayout(WatchLayout {
            request,
            space: self.space.clone(),
        }));
        request
    }

    /// Waits for `pick` to take a message. Any error fails the test, with its code, request and
    /// text: the rig has one request out at a time, and none of them expects an error.
    fn until<T>(&self, what: &str, pick: impl Fn(DaemonMessage) -> Option<T>) -> T {
        self.answer(what, None, pick)
            .unwrap_or_else(|error| panic!("{}", ipc_failure(what, &error)))
    }

    /// Waits for `pick` to take a message, or for an error answering `request`, which is
    /// returned. Any other error fails the test, as in [`Self::until`].
    fn answer<T>(
        &self,
        what: &str,
        request: Option<RequestId>,
        pick: impl Fn(DaemonMessage) -> Option<T>,
    ) -> Result<T, ErrorMessage> {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let message = self
                .client
                .recv_within(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|| panic!("waiting for {what}"));
            if let DaemonMessage::Error(error) = message {
                if request.is_some() && error.request == request {
                    return Err(error);
                }
                panic!("{}", ipc_failure(what, &error));
            }
            if let Some(value) = pick(message) {
                return Ok(value);
            }
        }
    }

    fn place(&mut self, label: &str) -> String {
        let request = self.next_request();
        self.client
            .send(&ClientMessage::CreateAndPlace(CreateAndPlace {
                request,
                space: self.space.clone(),
                plugin: format!("fixture@1/{label}"),
                params: CreateParams::default(),
                title: None,
                tile: None,
            }));
        self.until("the placed plugin panel", |message| match message {
            DaemonMessage::PanelCreated(created) if created.request == request => {
                Some(created.panel)
            }
            _ => None,
        })
    }

    fn result(&mut self, panel: &str, capability: &str) -> String {
        // Placement may already have sent a push before we got PanelCreated. Ask for
        // a fresh snapshot instead of depending on the ordering of that push and reply.
        let request = self.watch();
        let snapshot = self.until("the refreshed panel list", |message| match message {
            DaemonMessage::Panels(panels) if panels.request == Some(request) => Some(panels),
            _ => None,
        });
        let finished = |panels: Panels| {
            panels.panels.into_iter().find(|entry| {
                entry.id == panel
                    && matches!(entry.state, PanelState::Validated | PanelState::Failed)
            })
        };
        let summary = finished(snapshot).unwrap_or_else(|| {
            self.until(
                &format!("the scheduled result for {capability}"),
                |message| match message {
                    DaemonMessage::Panels(panels) => finished(panels),
                    _ => None,
                },
            )
        });
        assert_eq!(
            summary.state,
            PanelState::Validated,
            "the loader did not return a result"
        );
        let result_id = summary.plugin.unwrap().announcement.unwrap().result_id;
        self.approved_manifest(panel, capability);
        let request = self.next_request();
        self.client
            .send(&ClientMessage::GetPanelResult(GetPanelResult {
                request,
                space: self.space.clone(),
                panel: panel.to_owned(),
                result_id,
            }));
        self.until("the panel result", |message| match message {
            DaemonMessage::PanelResult(result) if result.request == request => {
                assert_eq!(result.panel, panel);
                assert_eq!(result.result_id, result_id);
                Some(result.result.as_str().to_owned())
            }
            _ => None,
        })
    }

    /// Reads the panel's execution manifest, and checks that the placement approved it and that it
    /// names `capability`.
    ///
    /// While a known change to the space's settings or plugin lockfile is being read, the daemon
    /// shows no manifest (SPEC, `get_execution_manifest`). The watcher reports such a change with
    /// no edit behind it: when it arms the `.workspace/` the first placement created, and after an
    /// FSEvents rescan under load. Either can land after the panel's result, so that refusal is
    /// asked again until the read lands; any other error fails the test.
    fn approved_manifest(&mut self, panel: &str, capability: &str) {
        let what = "the execution approval";
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let request = self.next_request();
            self.client
                .send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
                    request,
                    space: self.space.clone(),
                    panel: panel.to_owned(),
                }));
            let answer = self.answer(what, Some(request), |message| match message {
                DaemonMessage::ExecutionManifest(manifest) if manifest.request == request => {
                    assert!(
                        manifest.approved,
                        "the user placement did not approve the manifest"
                    );
                    let text: Value = serde_json::from_str(&manifest.manifest).unwrap();
                    assert!(text["capabilities"]["mcp"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|cap| cap == capability));
                    Some(())
                }
                _ => None,
            });
            match answer {
                Ok(()) => return,
                Err(error)
                    if error.code == ErrorCode::InvalidRequest
                        && error.message.ends_with(INPUTS_READING)
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(error) => panic!("{}", ipc_failure(what, &error)),
            }
        }
    }

    fn stop(&mut self) {
        self.daemon.terminate();
        assert!(
            self.daemon.wait_exit().success(),
            "combined did not stop cleanly"
        );
    }
}

fn loader_value(result: &str) -> Value {
    let records: Value = serde_json::from_str(result).unwrap();
    serde_json::from_str(records[0]["text"].as_str().unwrap()).unwrap()
}

fn remote(https: &HttpsServer) -> Value {
    json!({
        "label":"remote", "transport":"http", "url":https.uri, "bearer_env":BEARER_ENV,
        "timeout_ms":8000, "ttl_ms":0,
    })
}

fn https_tool_reply(request: &Request, call_reply: impl FnOnce() -> Reply) -> Reply {
    match request.rpc_method() {
        Some("initialize") => Reply::json(request.initialize()),
        Some("notifications/initialized") => Reply::status("202 Accepted"),
        Some("tools/call") => call_reply(),
        _ => Reply::status("405 Method Not Allowed"),
    }
}

async fn check_https_tool_request(https: &HttpsServer) {
    let is_call = |req: &Request| req.rpc_method() == Some("tools/call");
    https
        .wait_for(|requests| requests.iter().any(is_call))
        .await;
    let requests = https.requests();
    let mut calls = requests.iter().filter(|req| is_call(req));
    let call = calls.next().unwrap();
    assert!(calls.next().is_none(), "the daemon replayed the tool call");
    assert_eq!(call.method, "POST");
    assert_eq!(call.path, "/mcp");
    assert_eq!(call.body["params"]["name"], "Read");
    assert!(
        call.body["params"]["arguments"] == json!({"marker":CALL_ARG}),
        "wrong call argument"
    );
    assert!(
        call.headers.get("authorization") == Some(&format!("Bearer {BEARER_VALUE}")),
        "the peer did not receive the exact approved bearer"
    );
}

#[cfg(target_os = "macos")]
fn assert_active_tcp_snapshot(daemon: &DaemonProcess, endpoint: &str) {
    let pid = daemon.pid().to_string();
    let mut command = Command::new("/usr/sbin/lsof");
    command.args(["-nP", "-a", "-p", &pid, "-iTCP"]);
    let output = run_to_exit(command, ANSWER_WAIT);
    assert!(
        output.status.success(),
        "lsof failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let snapshot = String::from_utf8(output.stdout).unwrap();
    assert!(
        snapshot.lines().any(|row| {
            let fields: Vec<_> = row.split_whitespace().collect();
            fields.get(1) == Some(&pid.as_str())
                && matches!(fields.as_slice(), [.., "TCP", connection, "(ESTABLISHED)"]
                if connection.split_once("->").is_some_and(|(local, peer)| {
                    peer == endpoint && local.strip_prefix("127.0.0.1:")
                        .is_some_and(|port| port.parse::<u16>().is_ok_and(|port| port != 0))
                }))
        }),
        "no outbound ESTABLISHED row for PID {pid} to {endpoint}:\n{snapshot}"
    );
    assert!(
        !snapshot.split_whitespace().any(|field| field == "(LISTEN)"),
        "the active daemon is listening:\n{snapshot}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn active_mcp_daemon_does_not_listen() {
    let binary = fs::read(env!("CARGO_BIN_EXE_combined")).unwrap();
    for name in ["COMBINE_TEST_MCP_CA_FILE", "COMBINE_TEST_MCP_HTTPS_URL"] {
        assert!(
            binary
                .windows(name.len())
                .any(|bytes| bytes == name.as_bytes()),
            "the test-support daemon is missing {name}"
        );
    }
    let scratch = ShortTempDir::new();
    let (release, held) = watch::channel(false);
    let https = HttpsServer::start(move |request| {
        let held = held.clone();
        async move {
            https_tool_reply(&request, || {
                let mut reply = Reply::json(request.respond(json!({
                    "content":[{"type":"text","text":"held HTTPS result"}]
                })));
                reply.hold = Some(held);
                reply
            })
        }
    })
    .await;
    let mut rig = McpDaemon::start(&scratch, Some(&https), vec![remote(&https)]);
    let panel = rig.place("remote");
    check_https_tool_request(&https).await;
    #[cfg(target_os = "macos")]
    assert_active_tcp_snapshot(
        &rig.daemon,
        https
            .uri
            .strip_prefix("https://")
            .unwrap()
            .strip_suffix("/mcp")
            .unwrap(),
    );
    release.send(true).unwrap();
    let result = rig.result(&panel, "remote/Read");
    assert_eq!(
        loader_value(&result),
        json!({
            "content":[{"type":"text","text":"held HTTPS result"}], "structuredContent":null
        })
    );
    rig.stop();
}

#[cfg(target_os = "macos")]
mod stdio_fixture {
    use super::*;

    pub(super) const CHILD_STDERR: &str = "fixture-private-child-stderr";
    pub(super) const LAUNCH_VALUE: &str = "fixture-private-launch-value";
    pub(super) const LAUNCH_ENV: &str = "MCP_DAEMON_LAUNCH";
    pub(super) const LITERAL_ARG: &str = "literal $HOME; $(exit 99) *";

    // Use the system interpreter of an approved shebang, not a shell or a PATH lookup.
    const SERVER: &str = r#"#!/usr/bin/perl
use strict;
use warnings;
use Cwd qw(getcwd);
use JSON::PP qw(decode_json encode_json);
$| = 1;
alarm 30;
while (my $line = <STDIN>) {
    my $msg = decode_json($line);
    my $method = $msg->{method};
    my $result;
    if ($method eq 'initialize') {
        $result = {
            protocolVersion => $msg->{params}{protocolVersion},
            capabilities => { tools => {} },
            serverInfo => { name => 'fixture', version => '1' },
        };
    } elsif ($method eq 'tools/call' && $msg->{params}{name} eq 'Read') {
        my $arg_ok = $msg->{params}{arguments}{marker} eq 'fixture-private-call-argument';
        if ($ARGV[0] eq 'fail') {
            my $stderr = "fixture-private-child-stderr\n";
            my $wrote = syswrite(STDERR, $stderr);
            open(my $mark, '>', 'seen.json') or die $!;
            print $mark encode_json({
                call_arg => $arg_ok ? 1 : 0,
                launch_env => $ENV{MCP_DAEMON_LAUNCH} eq 'fixture-private-launch-value' ? 1 : 0,
                stderr => defined($wrote) && $wrote == length($stderr) ? 1 : 0,
            }) or die $!;
            close($mark) or die $!;
            $result = { isError => JSON::PP::true, content => [{type => 'text', text => 'fixture-private-peer-error'}] };
        } else {
            my $descendant = fork();
            die $! unless defined($descendant);
            unless ($descendant) {
                close(STDIN);
                close(STDOUT);
                close(STDERR);
                sleep 30;
                exit 0;
            }
            $result = {
                content => [{type => 'text', text => 'stdio pipe result'}],
                structuredContent => {
                    cwd => getcwd(), argv => [@ARGV], env => {%ENV},
                    pid => $$, descendant => $descendant, call_arg => $arg_ok ? 1 : 0,
                },
            };
        }
    } else {
        next;
    }
    print encode_json({ jsonrpc => '2.0', id => $msg->{id}, result => $result }), "\n" or die $!;
}
"#;

    fn executable(path: &Path, program: &str) {
        fs::write(path, program).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    pub(super) fn server(scratch: &ShortTempDir, mode: &str) -> Value {
        let cwd = scratch.path().join("stdio-cwd");
        fs::create_dir(&cwd).unwrap();
        let program = scratch.path().join("mcp-server");
        executable(&program, SERVER);
        json!({
            "label":"local", "transport":"stdio", "program":program,
            "cwd":cwd, "args":[mode, LITERAL_ARG, ""], "env":{LAUNCH_ENV:LAUNCH_VALUE},
        })
    }

    pub(super) fn bare_text(scratch: &ShortTempDir, marker: &Path) -> Value {
        let program = scratch.path().join("bare-text");
        executable(&program, "printf 'shell fallback ran' > \"$1\"\n");
        json!({
            "label":"bare", "transport":"stdio", "program":program,
            "cwd":scratch.path(), "args":[marker],
        })
    }

    pub(super) fn group(pid: libc::pid_t) -> libc::pid_t {
        // SAFETY: A read-only group query for the PID reported by the fixture.
        unsafe { libc::getpgid(pid) }
    }
}

fn assert_fixed_mcp_failure(result: &str) {
    assert!(
        loader_value(result)
            == json!({
                "name":"SourceError", "code":"source_failed", "message":"MCP source failed",
            }),
        "the scheduled call did not return the fixed MCP source failure"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn mcp_stdio_uses_executable_spawner() {
    use stdio_fixture::{group, LAUNCH_ENV, LAUNCH_VALUE, LITERAL_ARG};

    let scratch = ShortTempDir::new();
    let marker = scratch.path().join("shell-ran");
    let servers = vec![
        stdio_fixture::server(&scratch, "ok"),
        stdio_fixture::bare_text(&scratch, &marker),
    ];
    let mut rig = McpDaemon::start(&scratch, None, servers);

    let bare = rig.place("bare");
    assert_fixed_mcp_failure(&rig.result(&bare, "bare/Read"));
    assert!(!marker.exists(), "the bare executable text ran in a shell");

    let panel = rig.place("local");
    let result = loader_value(&rig.result(&panel, "local/Read"));
    let launch = &result["structuredContent"];
    let child = i32::try_from(launch["pid"].as_i64().expect("pipe reply from child")).unwrap();
    let descendant = i32::try_from(launch["descendant"].as_i64().unwrap()).unwrap();
    assert!(child > 0 && descendant > 0 && child != descendant);
    assert_eq!(group(child), child, "the server is not its group's leader");
    assert_eq!(
        group(descendant),
        child,
        "the descendant is not in the server's group"
    );
    rig.stop();
    assert!(
        wait_until(ANSWER_WAIT, || group(child) == -1
            && group(descendant) == -1),
        "daemon shutdown did not tear down both stdio processes"
    );
    assert_eq!(
        result["content"],
        json!([{"type":"text","text":"stdio pipe result"}])
    );
    assert_eq!(launch["call_arg"], 1);
    assert_eq!(
        launch["cwd"],
        json!(scratch.path().join("stdio-cwd").canonicalize().unwrap())
    );
    assert_eq!(launch["argv"], json!(["ok", LITERAL_ARG, ""]));
    assert!(
        launch["env"]
            == json!({
                "PATH":"/usr/bin:/bin:/usr/sbin:/sbin",
                "LANG":"en_US.UTF-8",
                "HOME":scratch.path().join("home"),
                LAUNCH_ENV:LAUNCH_VALUE,
            }),
        "the child environment differs from the defaults and the stored override"
    );
    assert!(!launch["env"].as_object().unwrap().contains_key(BEARER_ENV));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_daemon_diagnostics_do_not_expose_transport_sentinels() {
    let scratch = ShortTempDir::new();
    let https = HttpsServer::start(|request| async move {
        https_tool_reply(&request, || {
            Reply::json(json!({
                "jsonrpc":"2.0", "id":request.body["id"],
                "error":{"code":-32603,"message":RAW_PEER_ERROR},
            }))
        })
    })
    .await;
    #[cfg(target_os = "macos")]
    let servers = vec![remote(&https), stdio_fixture::server(&scratch, "fail")];
    #[cfg(not(target_os = "macos"))]
    let servers = vec![remote(&https)];
    let mut rig = McpDaemon::start(&scratch, Some(&https), servers);
    let panel = rig.place("remote");
    check_https_tool_request(&https).await;
    let remote_result = rig.result(&panel, "remote/Read");
    assert_fixed_mcp_failure(&remote_result);

    #[cfg(target_os = "macos")]
    let stdio_result = {
        let panel = rig.place("local");
        let result = rig.result(&panel, "local/Read");
        assert_fixed_mcp_failure(&result);
        let seen: Value =
            serde_json::from_slice(&fs::read(scratch.path().join("stdio-cwd/seen.json")).unwrap())
                .unwrap();
        assert_eq!(seen, json!({"call_arg":1,"launch_env":1,"stderr":1}));
        result
    };

    rig.stop();
    let log = rig.daemon.log();
    assert!(
        log.contains("backend fake"),
        "the daemon log was not captured"
    );
    assert!(
        log.lines()
            .any(|line| { line.starts_with("combined: trust ") && line.ends_with(" origin=user") }),
        "the log did not capture the real placement's trust audit"
    );
    for marker in [CALL_ARG, RAW_PEER_ERROR, BEARER_VALUE, &https.uri] {
        assert!(
            !log.contains(marker) && !remote_result.contains(marker),
            "private HTTP value escaped"
        );
    }
    #[cfg(target_os = "macos")]
    for marker in [
        CALL_ARG,
        RAW_PEER_ERROR,
        BEARER_VALUE,
        stdio_fixture::CHILD_STDERR,
        stdio_fixture::LAUNCH_VALUE,
    ] {
        assert!(
            !log.contains(marker)
                && !stdio_result.contains(marker)
                && !remote_result.contains(marker),
            "private stdio value escaped"
        );
    }
}

#[test]
fn version_names_the_protocol_and_unknown_commands_exit_2() {
    let scratch = ShortTempDir::new();
    let mut command = combined_command(&scratch);
    command.arg("--version");
    let output = run_to_exit(command, ANSWER_WAIT);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "combined {} (protocol {})\n",
            env!("CARGO_PKG_VERSION"),
            combine_protocol::PROTOCOL_VERSION
        )
    );

    let mut command = combined_command(&scratch);
    command.arg("frobnicate");
    let output = run_to_exit(command, ANSWER_WAIT);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.starts_with("combined: unknown command frobnicate"),
        "{stderr}"
    );
    assert!(stderr.contains("usage:"), "{stderr}");
    for line in stderr.lines() {
        assert!(line.starts_with("combined: "), "{line:?} in {stderr}");
    }
}

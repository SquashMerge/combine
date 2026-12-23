//! The terminal claim of a shim that a shared service runs, the OpenCode server the shim names
//! and the inbox it passes on: the walk over `ps`'s listing, and the real `combine mcp` binary,
//! under scripts that stand in for the services, with its `mcp_open` read on the way.

mod shim_support;

use std::io::{BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use combine_cli::ancestry::{ancestry_listed_by, read_listing, Ancestry};
use combine_protocol::{read_message, ClientMessage, McpCaller, WireMessage};
use combined::testing::ANSWER_WAIT;
use shim_support::{PanelServer, PanelServerConfig, Shim, ShimEnv, TestDiagramCheck};

const SERVICE: &str = "/x/lib/node_modules/@opencode/cli/bin/opencode.exe serve --service";
const PRIVATE_SERVER: &str = "/x/bin/opencode.exe serve --stdio --port 0";
const STANDALONE: &str = "/x/bin/opencode --standalone";
/// herdr-core as installed: an app whose name holds a space.
const CORE_APP: &str = "/Applications/Herdr Core.app/Contents/MacOS/herdr-core server";

/// A listing whose processes are `chain`, outermost first under pid 1, beside a shared service
/// that isn't an ancestor. Returns it with the innermost pid: the shim's parent.
fn listing(chain: &[&str]) -> (String, u32) {
    let mut listing = format!("    1     0 /sbin/launchd\n   50     1 {SERVICE}\n");
    let mut parent = 1;
    for (pid, args) in (100..).zip(chain) {
        listing.push_str(&format!("{pid:>5} {parent:>5} {args}\n"));
        parent = pid;
    }
    (listing, parent)
}

fn found(chain: &[&str]) -> Ancestry {
    let (listing, parent) = listing(chain);
    read_listing(&listing, parent)
}

fn dropped(chain: &[&str]) -> bool {
    found(chain).drops_claim
}

#[test]
fn a_shared_service_above_the_shim_drops_the_claim() {
    let chains: &[&[&str]] = &[
        &["/x/bin/opencode -c", SERVICE],
        &["opencode serve"],
        &["node /x/bin/opencode serve"],
        &["/x/bin/bun /x/bin/opencode serve"],
        &["/bin/zsh /x/bin/opencode serve"],
        &["opencode.exe serve --stdio --service"],
        &["/x/bin/codex app-server"],
        &["codex -c key=value app-server", "/bin/bash -c true"],
        // A standalone session started from the shell of a shared service's agent.
        &[SERVICE, "/bin/zsh", STANDALONE, PRIVATE_SERVER],
    ];
    for chain in chains {
        assert!(dropped(chain), "kept under {chain:?}");
    }
}

#[test]
fn any_other_ancestry_keeps_the_claim() {
    let chains: &[&[&str]] = &[
        &["-zsh", "claude"],
        &["/x/bin/opencode -c"],
        &["codex", "node /x/server.js serve app-server"],
        &["codex one two three four app-server"],
        &["/x/bin/hc", STANDALONE, PRIVATE_SERVER],
        &[SERVICE, "/x/bin/hc server", "claude"],
        &["codex app-server", "herdr-core", "claude"],
        &[SERVICE, CORE_APP, "claude"],
        &[],
    ];
    for chain in chains {
        assert!(!dropped(chain), "dropped under {chain:?}");
    }
}

#[test]
fn the_nearest_opencode_server_names_the_agent_program() {
    const SHARED: Option<&str> = Some("opencode");
    const PRIVATE: Option<&str> = Some("opencode --standalone");
    let chains: &[(&[&str], Option<&str>)] = &[
        (&["/x/bin/opencode -c", SERVICE], SHARED),
        (&[SERVICE, "/bin/zsh"], SHARED),
        (&["/x/bin/hc", STANDALONE, PRIVATE_SERVER], PRIVATE),
        (&[SERVICE, "/bin/zsh", STANDALONE, PRIVATE_SERVER], PRIVATE),
        (&["opencode serve"], None),
        (&["opencode.exe serve --stdio --service"], None),
        (&[SERVICE, "/x/bin/opencode -c"], None),
        (&[SERVICE, "/x/bin/hc server", "claude"], None),
        (&[SERVICE, CORE_APP, "claude"], None),
        (&["-zsh", "claude"], None),
        (&["codex app-server"], None),
        (&[], None),
    ];
    for (chain, program) in chains {
        assert_eq!(found(chain).agent_program, *program, "under {chain:?}");
    }
}

#[test]
fn a_listing_without_the_shims_parent_answers_nothing() {
    let listing = format!("1 0 /sbin/launchd\n50 1 {SERVICE}\n");
    let found = read_listing(&listing, 100);
    assert!(found.drops_claim);
    assert_eq!(found.agent_program, None);
    assert!(!read_listing(&listing, 1).drops_claim);
}

#[test]
fn the_walk_reads_at_most_64_ancestors() {
    let mut chain = vec![SERVICE];
    chain.extend(["/bin/sh"; 63]);
    assert!(dropped(&chain));
    chain.push("/bin/sh");
    assert!(!dropped(&chain));
}

#[test]
fn the_walk_ends_at_pid_1() {
    let listing = format!("1 0 {SERVICE}\n100 1 claude\n");
    assert!(!read_listing(&listing, 100).drops_claim);
}

#[test]
fn a_failed_or_slow_ps_drops_the_claim() {
    let shell = |script: &str| {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    };
    let drops = |ps: Command, limit| {
        let found = ancestry_listed_by(ps, 100, limit);
        assert_eq!(found.agent_program, None);
        found.drops_claim
    };
    let ample = Duration::from_secs(30);
    // The listing these print would keep the claim.
    assert!(!drops(shell("echo '100 1 claude'"), ample));
    assert!(drops(shell("echo '100 1 claude'; exit 1"), ample));
    assert!(drops(Command::new("/nonexistent/ps"), ample));

    let started = Instant::now();
    let slow = shell("echo '100 1 claude'; exec sleep 30");
    assert!(drops(slow, Duration::from_millis(200)));
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// A socket that passes a shim's connection on to the daemon at `server`'s, and hands over the
/// caller of its `mcp_open`.
fn tap(server: &PanelServer) -> (PathBuf, Receiver<McpCaller>) {
    let path = server.dir.path().join("tap");
    let listener = UnixListener::bind(&path).unwrap();
    let daemon = server.socket.clone();
    let (sender, callers) = mpsc::channel();
    std::thread::spawn(move || {
        let (shim, _) = listener.accept().unwrap();
        let mut daemon = UnixStream::connect(daemon).unwrap();
        let mut back = (daemon.try_clone().unwrap(), shim.try_clone().unwrap());
        std::thread::spawn(move || std::io::copy(&mut back.0, &mut back.1));
        let mut shim = BufReader::new(shim);
        while let Ok(Some(message)) = read_message::<ClientMessage, _>(&mut shim) {
            if let ClientMessage::McpOpen(open) = &message {
                let _ = sender.send(open.caller.clone());
            }
            if daemon.write_all(&message.encode().unwrap()).is_err() {
                return;
            }
        }
    });
    (path, callers)
}

/// The space a shim lands in, run under `under` with the claim of a terminal in another folder
/// than its own (the terminal's space when the claim is kept, else its folder's), and the
/// `agent_program` it sent.
fn claim_kept_under(under: &[(&str, &[&str])]) -> (bool, Option<String>) {
    let server = PanelServer::start(PanelServerConfig {
        diagram: TestDiagramCheck::Fake,
        ..PanelServerConfig::default()
    });
    server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    let other = server.dir.path().join("w2");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    let term = server.spawn_terminal_in(&other);
    server.wait_listed(&other);
    let socket = server.socket.to_str().unwrap().to_string();
    server.callers.set_socket(Some(&socket));
    let (tapped, callers) = tap(&server);
    let env = ShimEnv {
        socket: Some(tapped),
        terminal_id: Some(term.0.strip_prefix("fake:").unwrap().to_string()),
        terminal_socket: Some(socket),
        ..ShimEnv::new(&server)
    };

    let mut shim = Shim::spawn_under(&server, env, under);
    let listed = shim.wait_loaded();
    let space = listed.body["space"].as_str().unwrap();
    assert_eq!(shim.stderr(), "");
    let program = callers.recv_timeout(ANSWER_WAIT).unwrap().agent_program;
    if space == other.to_str().unwrap() {
        return (true, program);
    }
    assert_eq!(space, server.space.0);
    (false, program)
}

#[test]
fn a_shim_under_the_shared_service_drops_its_claim() {
    let found = claim_kept_under(&[
        ("opencode", &["-c"]),
        (
            "lib/node_modules/@opencode/cli/bin/opencode.exe",
            &["serve", "--service"],
        ),
    ]);
    assert_eq!(found, (false, Some("opencode".to_string())));
}

#[test]
fn a_shim_under_a_standalone_server_keeps_its_claim() {
    let found = claim_kept_under(&[
        ("opencode", &["--standalone"]),
        ("opencode.exe", &["serve", "--stdio", "--port", "0"]),
    ]);
    assert_eq!(found, (true, Some("opencode --standalone".to_string())));
}

#[test]
fn a_shim_passes_on_claude_codes_socket_and_nothing_else_of_its_messaging() {
    let server = PanelServer::start(PanelServerConfig::default());
    let home = server.dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (tapped, callers) = tap(&server);
    let mut shim = Command::new(env!("CARGO_BIN_EXE_combine"))
        .args(["mcp", "--socket"])
        .arg(&tapped)
        .env_clear()
        .env("HOME", &home)
        .env("CLAUDE_CODE_MESSAGING_SOCKET", "/tmp/claude/9.sock")
        .env("CLAUDE_CODE_MESSAGING_TOKEN", "secret-token")
        .env("CLAUDE_CODE_SESSION_ID", "secret-session")
        .current_dir(&home)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let caller = callers.recv_timeout(ANSWER_WAIT);
    let _ = shim.kill();
    let _ = shim.wait();
    let caller = caller.unwrap();
    assert_eq!(caller.agent_socket.as_deref(), Some("/tmp/claude/9.sock"));
    let sent = format!("{caller:?}");
    assert!(!sent.contains("secret"), "{sent}");
}

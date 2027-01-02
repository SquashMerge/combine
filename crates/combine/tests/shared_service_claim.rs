//! The terminal claim of a shim that a shared service runs, the OpenCode server the shim names
//! and the inbox it passes on: the walk over made-up processes, and the real `combine mcp` binary,
//! under scripts that stand in for the services, with its `mcp_open` read on the way.

mod shim_support;

use std::cell::Cell;
use std::io::{self, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};

use combine_cli::ancestry::{ancestry_of, Ancestry, Program};
use combine_protocol::{read_message, ClientMessage, McpCaller, WireMessage};
use combined::testing::ANSWER_WAIT;
use shim_support::{PanelServer, PanelServerConfig, Shim, ShimEnv, TestDiagramCheck};

const SERVICE: &str = "/x/lib/node_modules/@opencode/cli/bin/opencode.exe serve --service";
const PRIVATE_SERVER: &str = "/x/bin/opencode.exe serve --stdio --port 0";
const STANDALONE: &str = "/x/bin/opencode --standalone";
/// herdr-core as installed: an app whose name holds a space.
const CORE_APP: &str = "/Applications/Herdr Core.app/Contents/MacOS/herdr-core";

fn program(args: &[&str]) -> Program {
    Program::Args(args.iter().map(|arg| arg.to_string()).collect())
}

/// The arguments of `line`, split at its spaces.
fn run(line: &str) -> Program {
    match line {
        CORE_APP => program(&[CORE_APP, "server"]),
        _ => program(&line.split(' ').collect::<Vec<_>>()),
    }
}

/// The walk over `chain`, outermost first under pid 1: the last one is the shim's parent.
fn walked(chain: &[&str]) -> Option<Ancestry> {
    let parent = if chain.is_empty() {
        1
    } else {
        99 + chain.len() as u32
    };
    let read = |pid: u32| match pid.checked_sub(100).map(|at| at as usize) {
        Some(at) if at < chain.len() => Ok((if at == 0 { 1 } else { pid - 1 }, run(chain[at]))),
        _ => Err(io::ErrorKind::NotFound.into()),
    };
    ancestry_of(|| parent, read)
}

fn found(chain: &[&str]) -> Ancestry {
    walked(chain).unwrap()
}

fn dropped(chain: &[&str]) -> bool {
    found(chain).drops_claim
}

#[test]
fn a_shared_service_above_the_shim_drops_the_claim() {
    let chains: &[&[&str]] = &[
        &["/x/bin/opencode -c", SERVICE],
        &["opencode serve"],
        &["/x/bin/opencode2 serve"],
        &["codex --search exec app-server"],
        &["node /x/bin/opencode serve"],
        &["/x/bin/bun /x/bin/opencode serve"],
        &["/bin/zsh /x/bin/opencode serve"],
        &["opencode.exe serve --stdio --service"],
        &["/x/bin/codex app-server"],
        &["codex -c key=value app-server", "/bin/bash -c true"],
        &["codex -c a=1 -c b=2 --strict-config --enable=x app-server --listen unix://"],
        &["opencode --print-logs --log-level INFO --port 0 --hostname x serve"],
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
        &["codex exec app-server"],
        &["codex -c a=1 exec -m x app-server"],
        &["codex -- app-server"],
        &["codex --strict-config -- app-server"],
        &["opencode --print-logs -- serve"],
        &["/x/bin/opencode2 -c"],
        &["opencode run serve"],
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

/// What the walk says of a shim under `above`, outermost first under pid 1.
fn under(above: &[Program]) -> Ancestry {
    let top = 99 + above.len() as u32;
    let read = |pid: u32| {
        let program = match &above[pid as usize - 100] {
            Program::Args(args) => Program::Args(args.clone()),
            Program::Name(name) => Program::Name(name.clone()),
        };
        Ok((if pid == 100 { 1 } else { pid - 1 }, program))
    };
    ancestry_of(|| top, read).unwrap()
}

/// What stands inside one argument is no flag, subcommand or program.
#[test]
fn an_argument_is_never_split() {
    let shared = Ancestry {
        drops_claim: true,
        agent_program: None,
    };
    for gap in [" ", "\t", "\n"] {
        let inside = format!("x{gap}--stdio");
        let chains: [&[&str]; 3] = [
            &["/x/bin/opencode", "serve", &inside],
            &["node", "/x/bin/opencode", "serve", &inside],
            &["/x/my tools/opencode", "serve", &inside],
        ];
        for args in chains {
            assert_eq!(under(&[program(args)]), shared, "under {args:?}");
        }
        let prompt = format!("say{gap}app-server");
        assert!(!under(&[program(&["codex", &prompt])]).drops_claim);
        let script = format!("x{gap}opencode");
        assert!(!under(&[program(&["sh", &script, "serve"])]).drops_claim);
    }
}

/// How another user's program was started can't be read, so it may be a service.
#[test]
fn another_users_program_counts_by_its_name() {
    for (name, drops) in [
        ("opencode", true),
        ("opencode.exe", true),
        ("opencode2", true),
        ("codex", true),
        ("login", false),
    ] {
        let found = under(&[Program::Name(name.to_owned()), run("-zsh")]);
        assert_eq!(found.drops_claim, drops, "{name}");
        assert_eq!(found.agent_program, None);
    }
}

fn gone<T>() -> io::Result<T> {
    Err(io::ErrorKind::NotFound.into())
}

/// As when the one in the middle ends: the shim's parent gets another one.
#[test]
fn a_process_that_cannot_be_read_starts_the_walk_anew() {
    let middle = Cell::new(200);
    let read = |pid| match pid {
        101 => Ok((middle.replace(100), run("-zsh"))),
        100 => Ok((1, run("claude"))),
        _ => gone(),
    };
    assert!(!ancestry_of(|| 101, read).unwrap().drops_claim);
    assert_eq!(middle.get(), 100);
}

/// The shim's environment is still the service's.
#[test]
fn a_shared_service_that_was_seen_once_keeps_dropping_the_claim() {
    let service = Cell::new(Some(SERVICE));
    let read = |pid| match pid {
        101 => Ok(match service.take() {
            Some(service) => (200, run(service)),
            None => (1, run(PRIVATE_SERVER)),
        }),
        _ => gone(),
    };
    let found = ancestry_of(|| 101, read);
    let dropped = Ancestry {
        drops_claim: true,
        agent_program: None,
    };
    assert_eq!(found, Some(dropped));
}

/// Whatever ended may have been a service, whether the walk had seen it or not.
#[test]
fn a_shim_whose_parent_ended_meanwhile_has_no_answer() {
    for next in [1, 100] {
        for first_reads in [true, false] {
            let parents = Cell::new(101);
            let parent = || parents.replace(next);
            let read = |pid| match pid {
                100 => Ok((1, run("claude"))),
                101 if first_reads => Ok((200, run(SERVICE))),
                _ => gone(),
            };
            assert_eq!(ancestry_of(parent, read), None);
        }
    }
}

/// Also when the walk had read all it needed by then.
#[test]
fn a_shim_whose_parent_ended_during_a_good_walk_has_no_answer() {
    let parent = Cell::new(100);
    let read = |_| {
        parent.set(1);
        Ok((1, run(PRIVATE_SERVER)))
    };
    assert_eq!(ancestry_of(|| parent.get(), read), None);
}

/// Also when it is further up: a service may be there.
#[test]
fn an_ancestor_that_stays_unreadable_answers_nothing() {
    let reads = Cell::new(0);
    let read = |pid| {
        reads.set(reads.get() + 1);
        match pid {
            101 => Ok((100, run("claude"))),
            _ => Err(io::ErrorKind::PermissionDenied.into()),
        }
    };
    assert_eq!(ancestry_of(|| 101, read), None);
    assert_eq!(reads.get(), 6);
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
    let read = |pid| match pid {
        100 => Ok((1, run("claude"))),
        _ => panic!("read {pid}"),
    };
    assert!(!ancestry_of(|| 100, read).unwrap().drops_claim);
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

/// The space a shim lands in, run as `spawn` does with the claim of a terminal in another folder
/// than its own (the terminal's space when the claim is kept, else its folder's), and the
/// `agent_program` it sent.
fn claim_kept_under(under: &[(&str, &[&str])]) -> (bool, Option<String>) {
    claim_kept(|server, env| Shim::spawn_under(server, env, under))
}

fn claim_kept(spawn: impl FnOnce(&PanelServer, ShimEnv) -> Shim) -> (bool, Option<String>) {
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

    let mut shim = spawn(&server, env);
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
fn a_flag_inside_an_argument_makes_no_standalone_server() {
    let found = claim_kept_under(&[("opencode", &["serve", "x\t--stdio"])]);
    assert_eq!(found, (false, None));
}

/// It asks the system itself: a busy Mac once took too long to run `ps` for it, and the agent's
/// items had no owner until the server was restarted.
#[cfg(target_os = "macos")]
#[test]
fn a_shim_that_can_start_no_process_keeps_its_claim() {
    let found = claim_kept(Shim::spawn_unable_to_fork);
    assert_eq!(found, (true, None));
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

//! The terminal claim of a shim that a shared service runs: the walk over `ps`'s listing, and
//! the real `combine mcp` binary under scripts that stand in for the services.

mod shim_support;

use std::process::Command;
use std::time::{Duration, Instant};

use combine_cli::ancestry::{drops_claim_listed_by, under_shared_service};
use shim_support::{PanelServer, PanelServerConfig, Shim, ShimEnv, TestDiagramCheck};

const SERVICE: &str = "/x/lib/node_modules/@opencode/cli/bin/opencode.exe serve --service";
const PRIVATE_SERVER: &str = "/x/bin/opencode.exe serve --stdio --port 0";
const STANDALONE: &str = "/x/bin/opencode --standalone";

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

fn dropped(chain: &[&str]) -> bool {
    let (listing, parent) = listing(chain);
    under_shared_service(&listing, parent)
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
        &[],
    ];
    for chain in chains {
        assert!(!dropped(chain), "dropped under {chain:?}");
    }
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
    assert!(!under_shared_service(&listing, 100));
}

#[test]
fn a_failed_or_slow_ps_drops_the_claim() {
    let shell = |script: &str| {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    };
    let drops = |ps: Command, limit| drops_claim_listed_by(ps, 100, limit);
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

/// The space a shim lands in, run under `under` with the claim of a terminal in another folder
/// than its own: the terminal's space when the claim is kept, else its folder's.
fn claim_kept_under(under: &[(&str, &[&str])]) -> bool {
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
    let env = ShimEnv {
        terminal_id: Some(term.0.strip_prefix("fake:").unwrap().to_string()),
        terminal_socket: Some(socket),
        ..ShimEnv::new(&server)
    };

    let mut shim = Shim::spawn_under(&server, env, under);
    let listed = shim.wait_loaded();
    let space = listed.body["space"].as_str().unwrap();
    assert_eq!(shim.stderr(), "");
    if space == other.to_str().unwrap() {
        return true;
    }
    assert_eq!(space, server.space.0);
    false
}

#[test]
fn a_shim_under_the_shared_service_drops_its_claim() {
    assert!(!claim_kept_under(&[
        ("opencode", &["-c"]),
        (
            "lib/node_modules/@opencode/cli/bin/opencode.exe",
            &["serve", "--service"]
        ),
    ]));
}

#[test]
fn a_shim_under_a_standalone_server_keeps_its_claim() {
    assert!(claim_kept_under(&[
        ("opencode", &["--standalone"]),
        ("opencode.exe", &["serve", "--stdio", "--port", "0"]),
    ]));
}

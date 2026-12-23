//! Whether a shared service runs the shim, so that the terminal its environment names isn't the
//! caller's own: one service runs the agents of many terminals, and its MCP servers inherit the
//! ID of whichever terminal first started it.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// How long `ps` may take.
const PS_LIMIT: Duration = Duration::from_secs(2);
/// The most ancestors the walk reads.
const MAX_STEPS: usize = 64;

/// What one ancestor is to the walk.
enum Step {
    /// The terminal core: nothing above it runs the shim.
    Core,
    /// `codex app-server`.
    CodexService,
    OpenCode(OpenCode),
    Other,
}

/// How an `opencode` process was started.
enum OpenCode {
    /// `serve --service`: the one server every terminal's OpenCode talks to.
    Service,
    /// `serve --stdio`: the private server of one `opencode --standalone`.
    Standalone,
    /// Any other `serve`.
    OtherServer,
    NotServing,
}

fn base_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

fn step(args: &str) -> Step {
    let words: Vec<&str> = args.split_whitespace().collect();
    // An interpreter or a shell stands for the script it runs.
    let at = match words.first().map(|word| base_name(word)) {
        Some("node" | "bun" | "sh" | "bash" | "zsh") => 1,
        _ => 0,
    };
    let Some((program, rest)) = words.get(at..).and_then(<[&str]>::split_first) else {
        return Step::Other;
    };
    let among_next = |wanted: &str| rest.iter().take(4).any(|word| *word == wanted);
    match base_name(program) {
        "hc" | "herdr-core" => Step::Core,
        "codex" if among_next("app-server") => Step::CodexService,
        "opencode" | "opencode.exe" => Step::OpenCode(if !among_next("serve") {
            OpenCode::NotServing
        } else {
            match (rest.contains(&"--stdio"), rest.contains(&"--service")) {
                (true, false) => OpenCode::Standalone,
                (false, true) => OpenCode::Service,
                _ => OpenCode::OtherServer,
            }
        }),
        _ => Step::Other,
    }
}

/// One `ps` row: the process, its parent and its arguments.
fn row(line: &str) -> Option<(u32, (u32, &str))> {
    let (pid, rest) = line.trim_start().split_once(' ')?;
    let (ppid, args) = rest.trim_start().split_once(' ')?;
    Some((pid.parse().ok()?, (ppid.parse().ok()?, args)))
}

/// The steps from `parent` up, ending before pid 1 and before the terminal core.
fn ancestors(listing: &str, parent: u32) -> impl Iterator<Item = Step> + '_ {
    let table: HashMap<u32, (u32, &str)> = listing.lines().filter_map(row).collect();
    let mut pid = parent;
    std::iter::from_fn(move || {
        if pid <= 1 {
            return None;
        }
        let (ppid, args) = *table.get(&pid)?;
        pid = ppid;
        Some(step(args))
    })
    .take(MAX_STEPS)
    .take_while(|step| !matches!(step, Step::Core))
}

/// Whether a shared service is `parent` or above it, in `listing`: the output of
/// `ps -o pid=,ppid=,args=`.
pub fn under_shared_service(listing: &str, parent: u32) -> bool {
    ancestors(listing, parent).any(|step| {
        matches!(
            step,
            Step::CodexService | Step::OpenCode(OpenCode::Service | OpenCode::OtherServer)
        )
    })
}

/// What `command` prints, if it succeeds within `limit`.
fn output(mut command: Command, limit: Duration) -> Option<String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = sender.send(stdout.read_to_end(&mut bytes).map(|_| bytes));
    });
    let read = receiver.recv_timeout(limit);
    if read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().ok()?;
    let bytes = read.ok()?.ok()?;
    // Another process's arguments needn't be UTF-8.
    status
        .success()
        .then(|| String::from_utf8_lossy(&bytes).into_owned())
}

/// [`drops_claim`] with the listing `ps` prints. When it gives none in time the claim is
/// dropped too: no terminal is better than another agent's.
pub fn drops_claim_listed_by(ps: Command, parent: u32, limit: Duration) -> bool {
    match output(ps, limit) {
        Some(listing) => under_shared_service(&listing, parent),
        None => true,
    }
}

/// Whether the shim must leave its terminal claim out.
pub fn drops_claim() -> bool {
    let mut ps = Command::new("/bin/ps");
    ps.args(["-A", "-ww", "-o", "pid=,ppid=,args="]);
    drops_claim_listed_by(ps, std::os::unix::process::parent_id(), PS_LIMIT)
}

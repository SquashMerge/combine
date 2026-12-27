//! What the shim's ancestry says about the caller. A shared service that runs the shim means the
//! terminal its environment names isn't the caller's own: one service runs the agents of many
//! terminals, and its MCP servers inherit the ID of whichever terminal first started it. The
//! nearest OpenCode server above the shim is the one that runs the caller's session.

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

/// Where herdr-core's program is when installed as an app, whose path holds a space, so that the
/// arguments split at spaces don't name it. With ` /` before it, it is an argument to another
/// program.
const CORE_IN_APP: &str = ".app/Contents/MacOS/herdr-core";

fn step(args: &str) -> Step {
    let core_app = args.starts_with('/')
        && args.split_once(CORE_IN_APP).is_some_and(|(before, rest)| {
            !before.contains(" /") && (rest.is_empty() || rest.starts_with(' '))
        });
    if core_app {
        return Step::Core;
    }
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
fn ancestors<'a>(
    table: HashMap<u32, (u32, &'a str)>,
    parent: u32,
) -> impl Iterator<Item = Step> + 'a {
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

/// What the walk tells the shim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ancestry {
    /// Whether the shim must leave its terminal claim out.
    pub drops_claim: bool,
    /// The OpenCode server that runs the caller, `opencode` for the shared service and
    /// `opencode --standalone` for a private one; `None` for any other or none.
    pub agent_program: Option<&'static str>,
}

/// No answer: no terminal is better than another agent's.
const UNKNOWN: Ancestry = Ancestry {
    drops_claim: true,
    agent_program: None,
};

/// What `listing`, the output of `ps -o pid=,ppid=,args=`, says of the shim whose parent is
/// `parent`. A listing without that parent (unless it is pid 1) answers nothing.
pub fn read_listing(listing: &str, parent: u32) -> Ancestry {
    let table: HashMap<u32, (u32, &str)> = listing.lines().filter_map(row).collect();
    if parent > 1 && !table.contains_key(&parent) {
        return UNKNOWN;
    }
    let mut drops_claim = false;
    let mut nearest = None;
    for step in ancestors(table, parent) {
        drops_claim |= matches!(
            step,
            Step::CodexService | Step::OpenCode(OpenCode::Service | OpenCode::OtherServer)
        );
        if let Step::OpenCode(opencode) = step {
            nearest.get_or_insert(opencode);
        }
    }
    Ancestry {
        drops_claim,
        agent_program: match nearest {
            Some(OpenCode::Service) => Some("opencode"),
            Some(OpenCode::Standalone) => Some("opencode --standalone"),
            Some(OpenCode::OtherServer | OpenCode::NotServing) | None => None,
        },
    }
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

/// [`ancestry`] with the listing `ps` prints.
pub fn ancestry_listed_by(ps: Command, parent: u32, limit: Duration) -> Ancestry {
    match output(ps, limit) {
        Some(listing) => read_listing(&listing, parent),
        None => UNKNOWN,
    }
}

/// What this shim's own ancestry says.
pub fn ancestry() -> Ancestry {
    let mut ps = Command::new("/bin/ps");
    ps.args(["-A", "-ww", "-o", "pid=,ppid=,args="]);
    ancestry_listed_by(ps, std::os::unix::process::parent_id(), PS_LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installed_core_is_named_by_the_program_and_not_by_an_argument() {
        let core = "/Applications/Herdr Core.app/Contents/MacOS/herdr-core";
        assert!(matches!(step(&format!("{core} server")), Step::Core));
        let service = format!("/x/bin/codex app-server --cd {core}");
        assert!(matches!(step(&service), Step::CodexService));
    }
}

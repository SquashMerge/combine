//! What the shim's ancestry says about the caller. A shared service that runs the shim means the
//! terminal its environment names isn't the caller's own: one service runs the agents of many
//! terminals, and its MCP servers inherit the ID of whichever terminal first started it. The
//! nearest OpenCode server above the shim is the one that runs the caller's session.

use std::io;

/// The most ancestors the walk reads.
const MAX_STEPS: usize = 64;
/// How often the walk is made when a process on it can't be read, such as one that just ended.
const WALKS: usize = 3;

/// Reads a process's parent and its arguments, with a space between them. The program hands it in,
/// since it needs `unsafe`, which the library forbids.
pub type ReadProcess = fn(u32) -> io::Result<(u32, String)>;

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

/// What the walk tells the shim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ancestry {
    /// Whether the shim must leave its terminal claim out.
    pub drops_claim: bool,
    /// The OpenCode server that runs the caller, `opencode` for the shared service and
    /// `opencode --standalone` for a private one; `None` for any other or none.
    pub agent_program: Option<&'static str>,
}

/// What the processes from `parent` up say, ending before pid 1 and before the terminal core.
fn walk(parent: u32, read: &impl Fn(u32) -> io::Result<(u32, String)>) -> io::Result<Ancestry> {
    let mut drops_claim = false;
    let mut nearest = None;
    let mut pid = parent;
    for _ in 0..MAX_STEPS {
        if pid <= 1 {
            break;
        }
        let (parent, args) = read(pid)?;
        match step(&args) {
            Step::Core => break,
            Step::CodexService => drops_claim = true,
            Step::OpenCode(opencode) => {
                drops_claim |= matches!(opencode, OpenCode::Service | OpenCode::OtherServer);
                nearest.get_or_insert(opencode);
            }
            Step::Other => {}
        }
        pid = parent;
    }
    Ok(Ancestry {
        drops_claim,
        agent_program: match nearest {
            Some(OpenCode::Service) => Some("opencode"),
            Some(OpenCode::Standalone) => Some("opencode --standalone"),
            Some(OpenCode::OtherServer | OpenCode::NotServing) | None => None,
        },
    })
}

/// What the ancestry of the process says whose parent `parent` names, or `None` when it can't be
/// read. A process whose parent ended gets another one, so each walk asks for the parent anew.
pub fn ancestry_of(
    parent: impl Fn() -> u32,
    read: impl Fn(u32) -> io::Result<(u32, String)>,
) -> Option<Ancestry> {
    (0..WALKS).find_map(|_| walk(parent(), &read).ok())
}

/// What this shim's own ancestry says.
pub fn ancestry(read: ReadProcess) -> Option<Ancestry> {
    ancestry_of(std::os::unix::process::parent_id, read)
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
